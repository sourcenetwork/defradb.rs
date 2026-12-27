//! Production implementation of REST operations using QueryRunner.

use std::sync::Arc;

use acp::nac::NodePermission;
use async_trait::async_trait;
use defra_core::RequestContext;
use identity::Did;
use serde_json::Value as JsonValue;

use crate::blob_handle::BlobHandle;
use crate::error::{QueryError, TransactionError};
use crate::executor::{QueryExecutor, QueryRequest, QueryResponse, TXN_CONFLICT_ERROR_CODE};
use crate::fetcher::CollectionProvider;
use crate::mapper::Requestable;
use crate::query_parse::ParsedOperation;
use crate::runner::QueryRunner;
use crate::txn::TransactionHandle;

use super::error::{RestError, RestResult};
use super::gql;
use super::trait_def::{CollectionDocIdsPage, CollectionDocIdsPagination, RestOperations};

/// The data a response carries; a Blob read over the cap answers `hash` and
/// `size` beside its error, so its data is used and the error only logged.
fn answered_data(response: QueryResponse, when_missing: &str) -> RestResult<JsonValue> {
    let Some(data) = response.data else {
        return Err(RestError::internal(
            response
                .errors
                .first()
                .map(|error| error.message.clone())
                .unwrap_or_else(|| when_missing.to_owned()),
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

    async fn execute(&self, query: &str, identity: Option<&Did>) -> RestResult<JsonValue> {
        if self.transaction.is_some() {
            return self
                .execute_request(QueryRequest::new(query), identity)
                .await;
        }
        let answered = self
            .runner
            .execute_query_with_identity(query, identity.cloned())
            .await;
        answered_data(answered, "query returned no data")
    }

    async fn execute_request(
        &self,
        request: QueryRequest,
        identity: Option<&Did>,
    ) -> RestResult<JsonValue> {
        let request = request
            .with_identity(identity.cloned())
            .with_context(self.runner.context().into_owned());
        if let Some((handle, _)) = &self.transaction {
            let response = self.runner.execute_in_txn(request, handle).await;
            if response.errors.iter().any(|error| {
                error
                    .extensions
                    .as_ref()
                    .is_some_and(|extension| extension.code == TXN_CONFLICT_ERROR_CODE)
            }) {
                return Err(RestError::TransactionConflict);
            }
            return answered_data(response, "transaction returned no data");
        }
        let answered = self.runner.execute(request).await;
        answered_data(answered, "query returned no data")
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
        let fields: Vec<_> = std::iter::once("_docID".into())
            .chain(coll.fields.iter().filter_map(|f| {
                if f.name == "_docID" || !f.kind.is_scalar() {
                    None
                } else {
                    Some(gql::whole_field(f))
                }
            }))
            .collect();
        let selection = fields.join(" ");

        let query = format!(
            r#"{{ {collection}(docID: "{doc_id}") {{ {selection} }} }}"#,
            collection = collection,
            doc_id = doc_id,
            selection = selection
        );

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

        let query = gql::build_list_ids_query(collection, None);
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

        let count_query = gql::build_count_query(collection);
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

        let query = gql::build_list_ids_query(collection, Some(pagination));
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

        let text = gql::build_blob_query(collection, doc_id, field, version);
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
}
