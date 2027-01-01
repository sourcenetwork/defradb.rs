//! Production implementation of REST operations using QueryRunner.

use std::sync::Arc;

use acp::nac::NodePermission;
use async_trait::async_trait;
use defra_core::RequestContext;
use identity::Did;
use serde_json::Value as JsonValue;

use crate::blob_handle::BlobHandle;
use crate::error::{QueryError, TransactionError};
use crate::executor::{
    QueryExecutor, QueryRequest, QueryResponse, QueryResponseError, TXN_CONFLICT_ERROR_CODE,
};
use crate::fetcher::CollectionProvider;
use crate::mapper::Requestable;
use crate::query_parse::ParsedOperation;
use crate::runner::QueryRunner;
use crate::txn::TransactionHandle;

use super::error::{RestError, RestResult};
use super::gql;
use super::trait_def::{CollectionDocIdsPage, CollectionDocIdsPagination, RestOperations};

/// The data a response carries. A Blob over the cap is refused beside the
/// document it is in, so an error beside data is only logged.
fn answered_data(response: QueryResponse) -> RestResult<JsonValue> {
    let conflict = response
        .errors
        .iter()
        .find(|error| error.code() == Some(TXN_CONFLICT_ERROR_CODE));
    if let Some(error) = conflict {
        return Err(response_error(error));
    }
    let Some(data) = response.data else {
        return Err(response.errors.first().map_or_else(
            || RestError::internal("query returned no data"),
            response_error,
        ));
    };
    for error in &response.errors {
        tracing::warn!(message = %error.message, "query answered with an error beside its data");
    }
    Ok(data)
}

/// Production implementation of REST operations using QueryRunner.
///
/// This wraps a QueryRunner and translates REST reads into GraphQL queries.
pub struct RestOperationsImpl {
    runner: Arc<QueryRunner>,
    transaction: Option<(TransactionHandle, Arc<dyn CollectionProvider>)>,
}

impl RestOperationsImpl {
    /// Create a new REST operations implementation.
    pub fn new(runner: Arc<QueryRunner>) -> Self {
        Self {
            runner,
            transaction: None,
        }
    }

    async fn find_collection(
        &self,
        name: &str,
    ) -> RestResult<Option<Arc<schema::CollectionVersion>>> {
        match &self.transaction {
            Some((_, provider)) => Ok(provider.get_collection(name).await?),
            None => match self.runner.get_collection(name).await {
                Ok(col) => Ok(Some(col)),
                Err(QueryError::CollectionNotFound(_)) => Ok(None),
                Err(error) => Err(RestError::internal(error.to_string())),
            },
        }
    }

    async fn get_collection(&self, name: &str) -> RestResult<Arc<schema::CollectionVersion>> {
        self.find_collection(name)
            .await?
            .ok_or_else(|| RestError::collection_not_found(name))
    }

    /// Go's `CollectionMiddleware` lookup then `GetDocument`: the caller
    /// `identity` needs `get-collection`, then `read-document` on the
    /// collection (or on the node when `collection_id` is `None`), decided in
    /// one call in the transaction this read runs in, if any. A refusal is
    /// Go's `not authorized to perform operation. Permission: <perm>`.
    async fn check_read_access(
        &self,
        collection_id: Option<&str>,
        identity: Option<&Did>,
    ) -> RestResult<()> {
        let mut context = self
            .runner
            .context()
            .into_owned()
            .with_identity(identity.map(ToString::to_string));
        if let Some((handle, _)) = &self.transaction {
            let id = handle.parse().map_err(|_| {
                RestError::internal(format!("invalid transaction ID: {}", &**handle))
            })?;
            context = context.with_txn(Some(id));
        }
        let permissions = [NodePermission::CollectionGet, NodePermission::DocumentRead];
        match collection_id.filter(|id| !id.is_empty()) {
            Some(collection_id) => self
                .runner
                .registry
                .check_collection_permissions_as(&context, collection_id, &permissions)
                .await
                .map_err(access_error),
            None => self
                .runner
                .registry
                .check_node_permissions_as(&context, &permissions)
                .await
                .map_err(access_error),
        }
    }

    /// Runs `query` as `identity`, as the same query sent as GraphQL runs: in
    /// the transaction this read belongs to, or, outside one, through the
    /// executor that makes the node access checks over every collection the
    /// query selects, in the snapshot its rows are read from.
    async fn execute(&self, query: &str, identity: Option<&Did>) -> RestResult<JsonValue> {
        self.execute_request(QueryRequest::new(query), identity)
            .await
    }

    async fn execute_request(
        &self,
        request: QueryRequest,
        identity: Option<&Did>,
    ) -> RestResult<JsonValue> {
        let request = request
            .with_identity(identity.cloned())
            .with_context(self.runner.context().into_owned());
        let response = match &self.transaction {
            Some((handle, _)) => self.runner.execute_in_txn(request, handle).await,
            None => self.runner.execute(request).await,
        };
        answered_data(response)
    }

    fn extract_doc_ids(&self, result: &JsonValue, collection: &str) -> RestResult<Vec<String>> {
        let docs = result.get(collection).ok_or_else(|| {
            tracing::warn!(
                collection = %collection,
                result = ?result,
                "Query result missing collection key"
            );
            RestError::internal(format!("query result missing key '{}'", collection))
        })?;

        let arr = docs.as_array().ok_or_else(|| {
            tracing::warn!(
                collection = %collection,
                result = ?result,
                "Query result collection is not an array"
            );
            RestError::internal(format!(
                "expected array for collection '{}', got {}",
                collection,
                match docs {
                    JsonValue::Null => "null",
                    JsonValue::Bool(_) => "boolean",
                    JsonValue::Number(_) => "number",
                    JsonValue::String(_) => "string",
                    JsonValue::Object(_) => "object",
                    JsonValue::Array(_) => "array",
                }
            ))
        })?;

        Ok(arr
            .iter()
            .filter_map(|doc| doc.get("_docID").and_then(|id| id.as_str()))
            .map(String::from)
            .collect())
    }

    fn extract_doc_id_total(&self, result: &JsonValue, collection: &str) -> RestResult<usize> {
        let total = result
            .get("total")
            .and_then(|value| value.as_u64())
            .ok_or_else(|| {
                tracing::warn!(
                    collection = %collection,
                    result = ?result,
                    "Count query result missing numeric total"
                );
                RestError::internal(format!(
                    "expected numeric total for collection '{}'",
                    collection
                ))
            })?;

        usize::try_from(total).map_err(|_| {
            RestError::internal(format!(
                "document count for collection '{}' exceeds platform limits",
                collection
            ))
        })
    }

    async fn fetch_full_document(
        &self,
        collection: &str,
        doc_id: &str,
        identity: Option<&Did>,
    ) -> RestResult<Option<JsonValue>> {
        let coll = self
            .get_collection(collection)
            .await
            .map_err(|e| RestError::internal(e.to_string()))?;
        let fields: Vec<_> = coll
            .fields
            .iter()
            .filter(|field| field.name != "_docID" && field.kind.is_scalar())
            .collect();
        let query = gql::build_document_query(collection, doc_id, &fields)?;

        // A request may fetch a value's missing pieces from peers.
        let result = self
            .execute_request(QueryRequest::new(query), identity)
            .await?;

        let doc = result
            .get(collection)
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .cloned();

        Ok(doc)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl RestOperations for RestOperationsImpl {
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn bind_request(&self, context: &RequestContext) -> Option<Arc<dyn RestOperations>> {
        Some(Arc::new(Self {
            runner: Arc::new(self.runner.for_request(context.clone())),
            transaction: self.transaction.clone(),
        }))
    }

    fn with_transaction(
        &self,
        handle: TransactionHandle,
    ) -> crate::Result<Arc<dyn RestOperations>> {
        self.with_transaction_rest(handle)
            .map_err(crate::error::QueryError::from)
    }

    async fn list_collections(&self) -> crate::Result<Vec<String>> {
        self.list_collections_rest()
            .await
            .map_err(crate::error::QueryError::from)
    }

    async fn get_collection_doc_ids(
        &self,
        collection: &str,
        identity: Option<&Did>,
    ) -> crate::Result<Vec<String>> {
        self.get_collection_doc_ids_rest(collection, identity)
            .await
            .map_err(crate::error::QueryError::from)
    }

    async fn get_collection_doc_ids_page(
        &self,
        collection: &str,
        pagination: CollectionDocIdsPagination,
        identity: Option<&Did>,
    ) -> crate::Result<CollectionDocIdsPage> {
        self.get_collection_doc_ids_page_rest(collection, pagination, identity)
            .await
            .map_err(crate::error::QueryError::from)
    }

    async fn get_document(
        &self,
        collection: &str,
        doc_id: &str,
        identity: Option<&Did>,
    ) -> crate::Result<Option<JsonValue>> {
        self.get_document_rest(collection, doc_id, identity)
            .await
            .map_err(crate::error::QueryError::from)
    }

    async fn get_blob(
        &self,
        collection: &str,
        doc_id: &str,
        field: &str,
        version: Option<&str>,
        identity: Option<&Did>,
    ) -> crate::Result<BlobHandle> {
        self.get_blob_rest(collection, doc_id, field, version, identity)
            .await
            .map_err(crate::error::QueryError::from)
    }
}
impl RestOperationsImpl {
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn with_transaction_rest(
        &self,
        handle: TransactionHandle,
    ) -> RestResult<Arc<dyn RestOperations>> {
        let provider = self.runner.transaction_collection_provider(&handle)?;
        Ok(Arc::new(Self {
            runner: self.runner.clone(),
            transaction: Some((handle, provider)),
        }))
    }

    async fn list_collections_rest(&self) -> RestResult<Vec<String>> {
        if let Some((_, provider)) = &self.transaction {
            let mut names = provider.list_collections().await?;
            names.sort();
            return Ok(names);
        }
        self.runner
            .collection_names()
            .await
            .map_err(|e| RestError::internal(e.to_string()))
    }

    async fn get_collection_doc_ids_rest(
        &self,
        collection: &str,
        identity: Option<&Did>,
    ) -> RestResult<Vec<String>> {
        let found = self.find_collection(collection).await?;
        self.check_read_access(
            found.as_ref().map(|col| col.collection_id.as_str()),
            identity,
        )
        .await?;
        if found.is_none() {
            return Err(RestError::collection_not_found(collection));
        }

        let query = gql::build_list_ids_query(collection, None)?;
        let result = self.execute(&query, identity).await?;
        self.extract_doc_ids(&result, collection)
    }

    async fn get_collection_doc_ids_page_rest(
        &self,
        collection: &str,
        pagination: CollectionDocIdsPagination,
        identity: Option<&Did>,
    ) -> RestResult<CollectionDocIdsPage> {
        let found = self.find_collection(collection).await?;
        self.check_read_access(
            found.as_ref().map(|col| col.collection_id.as_str()),
            identity,
        )
        .await?;
        if found.is_none() {
            return Err(RestError::collection_not_found(collection));
        }

        let count_query = gql::build_count_query(collection)?;
        let count_result = self.execute(&count_query, identity).await?;
        let total = self.extract_doc_id_total(&count_result, collection)?;

        if pagination.offset >= total {
            return Ok(CollectionDocIdsPage {
                doc_ids: Vec::new(),
                total,
                limit: pagination.limit,
                offset: pagination.offset,
            });
        }

        let query = gql::build_list_ids_query(collection, Some(pagination))?;
        let result = self.execute(&query, identity).await?;
        let doc_ids = self.extract_doc_ids(&result, collection)?;

        Ok(CollectionDocIdsPage {
            doc_ids,
            total,
            limit: pagination.limit,
            offset: pagination.offset,
        })
    }

    async fn get_document_rest(
        &self,
        collection: &str,
        doc_id: &str,
        identity: Option<&Did>,
    ) -> RestResult<Option<JsonValue>> {
        let found = self.find_collection(collection).await?;
        self.check_read_access(
            found.as_ref().map(|col| col.collection_id.as_str()),
            identity,
        )
        .await?;
        if found.is_none() {
            return Err(RestError::collection_not_found(collection));
        }

        self.fetch_full_document(collection, doc_id, identity).await
    }

    async fn get_blob_rest(
        &self,
        collection: &str,
        doc_id: &str,
        field: &str,
        version: Option<&str>,
        identity: Option<&Did>,
    ) -> RestResult<BlobHandle> {
        let found = self.find_collection(collection).await?;
        self.check_read_access(
            found.as_ref().map(|col| col.collection_id.as_str()),
            identity,
        )
        .await?;
        let Some(found) = found else {
            return Err(RestError::collection_not_found(collection));
        };
        let label = format!("{collection}.{field}");
        let Some(described) = found.field_by_name(field) else {
            return Err(RestError::NotFound(format!("field not found: {label}")));
        };
        if !described.kind.is_blob() {
            return Err(RestError::invalid_input(format!(
                "field is not a Blob. Field: {label}"
            )));
        }

        let text = gql::build_blob_query(collection, doc_id, field, version)?;
        let mut operation = QueryRequest::new(text).operation(None, self.runner.query_limits)?;
        ask_for_handle(&mut operation);
        let answered = self
            .execute_request(QueryRequest::parsed(operation), identity)
            .await?;
        let Some(row) = answered.get(collection).and_then(|rows| rows.get(0)) else {
            return Err(RestError::document_not_found(doc_id));
        };
        let doc_id = row
            .get("_docID")
            .and_then(JsonValue::as_str)
            .unwrap_or(doc_id);
        let value = row.get(field).unwrap_or(&JsonValue::Null);
        BlobHandle::from_row(doc_id, &label, value)?
            .ok_or_else(|| RestError::NotFound(format!("field has no value. Field: {label}")))
    }
}

/// Turns the Blob fields of a query the node wrote itself into handles.
fn ask_for_handle(operation: &mut ParsedOperation) {
    let ParsedOperation::Query { selects, .. } = operation else {
        return;
    };
    for select in selects {
        for field in &mut select.fields {
            if let Requestable::Blob(blob) = field {
                blob.handle = true;
            }
        }
    }
}

/// What a node access check that did not pass answers: a refusal is Go's
/// `not authorized to perform operation`, 401; a failure to decide (the
/// NAC store or a remote provider erring) is a backend error, mapped as any
/// other, so an unavailable provider is a 503 and the rest a 500.
fn access_error(error: QueryError) -> RestError {
    match error {
        QueryError::Transaction(TransactionError::Operation(message))
            if message.starts_with("not authorized to perform operation") =>
        {
            RestError::PermissionDenied(message)
        }
        other => RestError::internal(other.to_string()),
    }
}

/// What a query that did not run answers: the error as REST answers it,
/// whether or not the read is in a transaction. A collection found missing
/// while the read runs is a 404, a query that does not parse or validate (one
/// that names no collection of the node among them) a 400 and a refusal a
/// permission error. A conflict is the one a caller retries.
fn response_error(error: &QueryResponseError) -> RestError {
    if error.code() == Some(TXN_CONFLICT_ERROR_CODE) {
        return RestError::TransactionConflict;
    }
    match error.rest_error() {
        Some(rest) => rest.clone(),
        None if error.is_access_refused() => RestError::PermissionDenied(error.message.clone()),
        None => RestError::internal(error.message.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a refusal is a permission error: a check that failed to decide
    /// is not reported as the caller lacking the permission.
    #[test]
    fn a_failed_access_check_is_no_refusal() {
        let refused = access_error(
            TransactionError::Operation(
                "not authorized to perform operation. Permission: read-document".into(),
            )
            .into(),
        );
        assert!(matches!(refused, RestError::PermissionDenied(_)));
        let failed = access_error(
            TransactionError::Operation("acp error: acp provider unavailable".into()).into(),
        );
        assert!(matches!(
            failed,
            RestError::Internal(message) if message == "acp error: acp provider unavailable"
        ));
    }

    /// Makes one query error, afresh for each mode it is asked in.
    type MakesError = Box<dyn Fn() -> QueryError>;

    /// The query errors that can be made without a foreign payload, as a
    /// constructor each, so a test can make the same error twice.
    #[allow(clippy::type_complexity)]
    fn query_errors() -> Vec<MakesError> {
        let text = || "x".to_string();
        vec![
            Box::new(|| QueryError::MutationName("x".into())),
            Box::new(|| QueryError::Deadline("x".into())),
            Box::new(|| QueryError::IndexScanOutgrown),
            Box::new(|| QueryError::ResultMemoryExceeded),
            Box::new(|| QueryError::Parse("x".into())),
            Box::new(|| QueryError::UnknownMutationCollection("x".into())),
            Box::new(|| QueryError::InvalidFilter("x".into())),
            Box::new(move || QueryError::FilterFieldNotSelected {
                field: text(),
                collection: text(),
            }),
            Box::new(|| QueryError::UnknownField("x".into())),
            Box::new(move || QueryError::SubSelectionOnLeaf {
                field: text(),
                type_name: text(),
            }),
            Box::new(|| QueryError::CollectionNotFound("Users".into())),
            Box::new(|| QueryError::InvalidAggregateTarget("x".into())),
            Box::new(move || QueryError::TypeMismatch {
                expected: text(),
                actual: text(),
            }),
            Box::new(move || QueryError::UnexpectedType {
                property: text(),
                actual: text(),
            }),
            Box::new(|| QueryError::SecondaryRelationInput("x".into())),
            Box::new(|| QueryError::InvalidArgument("x".into())),
            Box::new(|| QueryError::DocumentAlreadyExists("x".into())),
            Box::new(|| QueryError::DocumentDeleted("x".into())),
            Box::new(|| QueryError::SubscriptionNeedsSse),
            Box::new(|| QueryError::TransactionConflict("x".into())),
            Box::new(|| QueryError::UniqueViolation("x".into())),
            Box::new(|| QueryError::VectorPendingLimit("x".into())),
            Box::new(|| QueryError::TransactionRetryExhausted("x".into())),
            Box::new(|| QueryError::AcpProviderUnavailable("x".into())),
            Box::new(|| QueryError::AccessCheckUnavailable { retryable: true }),
            Box::new(|| QueryError::AccessCheckUnavailable { retryable: false }),
            Box::new(|| QueryError::IndexOwed("x".into())),
            Box::new(move || QueryError::FullTextIndexNotReady {
                field: text(),
                collection: text(),
            }),
            Box::new(move || QueryError::CorruptViewCacheRow {
                view: text(),
                position: 1,
                message: text(),
            }),
            Box::new(|| QueryError::Schema(schema::SchemaError::DefinitionValidation("x".into()))),
            Box::new(|| QueryError::Execution("x".into())),
            Box::new(|| QueryError::DocumentNotFound("x".into())),
            Box::new(move || QueryError::HistoryPruned {
                doc_id: text(),
                cid: text(),
            }),
            Box::new(|| QueryError::InvalidDocId("x".into())),
            Box::new(|| QueryError::RequiredFieldMissing("x".into())),
            Box::new(|| QueryError::InvalidMutationInput("x".into())),
            Box::new(|| QueryError::Internal("x".into())),
            Box::new(|| QueryError::PermissionDenied("x".into())),
            Box::new(|| QueryError::AccessRefused("not authorized to perform operation".into())),
            Box::new(|| QueryError::WriteAuthorityUnavailable("x".into())),
            Box::new(move || QueryError::AcpRegistrationFailed {
                doc_id: text(),
                message: text(),
            }),
            Box::new(|| QueryError::Transaction(TransactionError::not_supported("x"))),
            Box::new(|| QueryError::Rest(Box::new(RestError::collection_not_found("x")))),
            Box::new(|| QueryError::Introspection("x".into())),
        ]
    }

    /// A read answers every error as the error itself is answered, in a
    /// transaction as outside one, a conflict being the one that is retried.
    #[test]
    fn a_query_that_did_not_run_keeps_the_status_it_always_had() {
        for make in query_errors() {
            let message = make().to_string();
            let answered = response_error(&QueryResponseError::from_query_error(make()));
            assert_eq!(
                format!("{answered:?}"),
                format!("{:?}", RestError::from(make())),
                "{message}"
            );
            if matches!(make(), QueryError::TransactionConflict(_)) {
                assert!(
                    matches!(answered, RestError::TransactionConflict),
                    "{message}: a conflict is retried"
                );
            }
        }
    }

    #[test]
    fn a_collection_that_is_not_found_is_not_found() {
        let error = QueryResponseError::from_query_error(QueryError::collection_not_found("Users"));
        assert!(matches!(
            response_error(&error),
            RestError::CollectionNotFound(name) if name == "Users"
        ));
    }

    /// An error that was not made from a query error, by the walk that
    /// refuses a permission or the commit that conflicts, is answered by its
    /// code or its message.
    #[test]
    fn an_error_made_from_a_message_is_answered_by_its_code_and_message() {
        let conflict = QueryResponseError::new("conflict").with_code(TXN_CONFLICT_ERROR_CODE);
        assert!(matches!(
            response_error(&conflict),
            RestError::TransactionConflict
        ));
        let refused = QueryResponseError::new("not authorized to perform operation");
        assert!(matches!(
            response_error(&refused),
            RestError::PermissionDenied(message)
                if message == "not authorized to perform operation"
        ));
        assert_eq!(
            format!("{:?}", response_error(&QueryResponseError::new("boom"))),
            format!("{:?}", RestError::internal("boom")),
        );
    }
}

#[cfg(test)]
mod access_tests {
    use super::*;
    use crate::test_utils::MockFetcher;
    use crate::txn::TransactionRegistry;

    /// Grants every node permission and every collection but `refused`.
    struct RefusesOne {
        refused: String,
    }

    #[async_trait::async_trait]
    impl TransactionRegistry for RefusesOne {
        fn abandon(&self, _handle: &TransactionHandle) {}

        async fn begin(&self, _readonly: bool) -> crate::Result<TransactionHandle> {
            Err(TransactionError::not_supported("no transactions").into())
        }

        async fn commit(&self, _handle: &TransactionHandle) -> crate::Result<()> {
            Err(TransactionError::not_supported("no transactions").into())
        }

        async fn discard(&self, _handle: &TransactionHandle) -> crate::Result<()> {
            Err(TransactionError::not_supported("no transactions").into())
        }

        async fn check_node_access_as(
            &self,
            _context: &RequestContext,
            _permission: NodePermission,
        ) -> crate::Result<()> {
            Ok(())
        }

        async fn check_collection_access_as(
            &self,
            _context: &RequestContext,
            collection_id: &str,
            permission: NodePermission,
        ) -> crate::Result<()> {
            if collection_id == self.refused {
                return Err(TransactionError::operation(format!(
                    "not authorized to perform operation. Permission: {}",
                    permission.as_str()
                ))
                .into());
            }
            Ok(())
        }
    }

    fn operations() -> RestOperationsImpl {
        let collections =
            crate::parse_sdl("type Alpha { name: String } type Beta { name: String }").unwrap();
        let refused = collections
            .iter()
            .find(|collection| collection.name == "Beta")
            .map(|collection| collection.collection_id.clone())
            .unwrap();
        let runner =
            QueryRunner::with_registry(MockFetcher::new(), collections, RefusesOne { refused });
        RestOperationsImpl::new(Arc::new(runner))
    }

    /// A read outside a transaction makes the node access checks of every
    /// collection its query selects, as the same query sent as GraphQL does.
    #[test]
    fn a_read_outside_a_transaction_checks_every_collection_it_selects() {
        workers::block_on(async {
            let operations = operations();
            let own = operations
                .execute("query { Alpha { _docID } }", None)
                .await
                .unwrap();
            assert!(own.get("Alpha").is_some());

            let error = operations
                .execute("query { Alpha { _docID } Beta { _docID } }", None)
                .await
                .unwrap_err();
            assert!(matches!(error, RestError::PermissionDenied(_)), "{error:?}");
        })
        .unwrap()
    }

    /// Whichever way the runner refuses a read, the error keeps the status it
    /// had before the read ran through the executor: a collection that is not
    /// found is a 404, a request that does not parse or validate is invalid
    /// input, and a refusal a permission error.
    #[test]
    fn a_read_the_runner_refuses_keeps_the_status_of_its_error() {
        workers::block_on(async {
            let operations = operations();
            for (query, status) in [
                ("query { Missing { _docID } }", "InvalidInput("),
                ("query { Alpha { missing } }", "InvalidInput("),
                (
                    "query { Alpha(filter: {missing: {_eq: 1}}) { _docID } }",
                    "InvalidInput(",
                ),
                ("query { Alpha { _docID }", "InvalidInput("),
                (
                    "query { Alpha { _docID } Beta { _docID } }",
                    "PermissionDenied(",
                ),
            ] {
                let error = operations.execute(query, None).await.unwrap_err();
                assert!(
                    format!("{error:?}").starts_with(status),
                    "{query}: {error:?}"
                );
            }
        })
        .unwrap()
    }
}

#[cfg(test)]
mod transaction_tests {
    use super::*;
    use crate::executor::QueryExecutor;
    use crate::test_utils::{MockFetcher, MockTxnRegistry};

    /// A read in a transaction is answered as the same read outside one is:
    /// what the transaction refuses is not a server error for being refused
    /// there.
    #[test]
    fn a_read_in_a_transaction_is_answered_as_a_read_outside_one() {
        workers::block_on(async {
            let collections = crate::parse_sdl("type Alpha { name: String }").unwrap();
            let runner = Arc::new(QueryRunner::with_registry(
                MockFetcher::new(),
                collections,
                MockTxnRegistry::new(MockFetcher::new()),
            ));
            let outside = RestOperationsImpl::new(runner.clone());
            let handle = runner.begin_txn(false).await.unwrap();
            let provider = runner.transaction_collection_provider(&handle).unwrap();
            let inside = RestOperationsImpl {
                runner: runner.clone(),
                transaction: Some((handle, provider)),
            };

            for query in [
                "query { Missing { _docID } }",
                "query { Alpha { missing } }",
                "query { Alpha(filter: {missing: {_eq: 1}}) { _docID } }",
                "query { Alpha { _docID }",
            ] {
                let after = outside.execute(query, None).await.unwrap_err();
                let within = inside.execute(query, None).await.unwrap_err();
                assert!(
                    matches!(after, RestError::InvalidInput(_)),
                    "{query}: {after:?}"
                );
                assert_eq!(
                    format!("{within:?}"),
                    format!("{after:?}"),
                    "{query}: in a transaction"
                );
            }
        })
        .unwrap()
    }
}
