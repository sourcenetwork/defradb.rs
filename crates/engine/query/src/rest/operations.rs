//! Production implementation of REST operations using QueryRunner.

use std::sync::Arc;

use acp::nac::NodePermission;
use async_trait::async_trait;
use defra_core::RequestContext;
use identity::Did;
use serde_json::Value as JsonValue;

use crate::error::{QueryError, TransactionError};
use crate::executor::{QueryExecutor, QueryRequest, TXN_CONFLICT_ERROR_CODE};
use crate::fetcher::CollectionProvider;
use crate::runner::QueryRunner;
use crate::txn::TransactionHandle;

use super::error::{RestError, RestResult};
use super::gql;
use super::trait_def::{CollectionDocIdsPage, CollectionDocIdsPagination, RestOperations};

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
        if let Some((handle, _)) = &self.transaction {
            let response = self
                .runner
                .execute_in_txn(
                    QueryRequest::new(query)
                        .with_identity(identity.cloned())
                        .with_context(self.runner.context().into_owned()),
                    handle,
                )
                .await;
            if let Some(error) = response.errors.first() {
                if error
                    .extensions
                    .as_ref()
                    .is_some_and(|extension| extension.code == TXN_CONFLICT_ERROR_CODE)
                {
                    return Err(RestError::TransactionConflict);
                }
                return Err(RestError::internal(error.message.clone()));
            }
            return response
                .data
                .ok_or_else(|| RestError::internal("transaction returned no data"));
        }
        Ok(self
            .runner
            .execute_query_with_identity(query, identity.cloned())
            .await?)
    }

    fn extract_doc_ids(mut result: JsonValue, collection: &str) -> RestResult<Vec<String>> {
        let Some(docs) = result.get_mut(collection) else {
            tracing::warn!(
                collection = %collection,
                result = ?result,
                "Query result missing collection key"
            );
            return Err(RestError::internal(format!(
                "query result missing key '{collection}'"
            )));
        };

        let kind = match docs {
            JsonValue::Array(rows) => {
                return crate::documents::take_row_ids(rows, collection)
                    .map_err(|error| RestError::internal(error.to_string()));
            }
            JsonValue::Null => "null",
            JsonValue::Bool(_) => "boolean",
            JsonValue::Number(_) => "number",
            JsonValue::String(_) => "string",
            JsonValue::Object(_) => "object",
        };
        tracing::warn!(
            collection = %collection,
            result = ?result,
            "Query result collection is not an array"
        );
        Err(RestError::internal(format!(
            "expected array for collection '{collection}', got {kind}"
        )))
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
        let fields: Vec<&str> = std::iter::once("_docID")
            .chain(coll.fields.iter().filter_map(|f| {
                if f.name == "_docID" || !f.kind.is_scalar() {
                    None
                } else {
                    Some(f.name.as_str())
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

        let result = self.execute(&query, identity).await?;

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
        Self::extract_doc_ids(result, collection)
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
        let doc_ids = Self::extract_doc_ids(result, collection)?;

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

    #[test]
    #[mantra_macros::req_test("defra.document.id.result_rows")]
    fn rest_ids_require_every_row() {
        use serde_json::json;

        let page = |rows| RestOperationsImpl::extract_doc_ids(json!({"User": rows}), "User");
        for bad in [
            json!({}),
            json!({"_docID":null}),
            json!({"_docID":7}),
            json!(false),
        ] {
            let result = page(json!([{"_docID":"b"},bad,{"_docID":"a"}]));
            assert!(
                matches!(result, Err(RestError::Internal(message)) if message == "User row 2 has no string _docID")
            );
        }
        assert_eq!(
            page(json!([{"_docID":"b"},{"_docID":"a"},{"_docID":"b"}])).unwrap(),
            ["b", "a", "b"]
        );
        assert!(page(json!([])).unwrap().is_empty());
    }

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
