//! Go-compatible index endpoint handlers.
//!
//! Route pattern: /api/v0/collections/{name}/indexes (collection in path).

use std::collections::BTreeMap;

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use db::client::serve;
use db::client::wire::{CreateIndexBody, IndexAnswer, ListedIndexAnswer};

use crate::handlers::txn_header::call_context;
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// Create an index (Go-compatible route).
///
/// POST /api/v0/collections/{name}/indexes
///
/// Requires `IndexCreate` permission when NAC is enabled.
pub async fn go_create_index(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(collection): Path<String>,
    Json(request): Json<CreateIndexBody>,
) -> crate::Result<Json<IndexAnswer>> {
    let client = state.require_index()?;
    Ok(Json(
        serve::create_index(client.as_ref(), &collection, &request, || {
            call_context(&identity, &headers)
        })
        .await?,
    ))
}

/// List indexes for a collection (Go-compatible route).
///
/// GET /api/v0/collections/{name}/indexes
///
/// Requires `IndexList` permission when NAC is enabled.
pub async fn go_list_indexes(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(collection): Path<String>,
) -> crate::Result<Json<Vec<ListedIndexAnswer>>> {
    let client = state.require_index()?;
    Ok(Json(
        serve::list_indexes(client.as_ref(), &collection, || {
            call_context(&identity, &headers)
        })
        .await?,
    ))
}

/// Delete an index (Go-compatible route).
///
/// DELETE /api/v0/collections/{name}/indexes/{index}
///
/// Requires `IndexDelete` permission when NAC is enabled.
/// Returns HTTP 200 with empty body to match Go DefraDB behavior.
pub async fn go_delete_index(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path((collection, index_name)): Path<(String, String)>,
) -> crate::Result<StatusCode> {
    let client = state.require_index()?;
    serve::delete_index(client.as_ref(), &collection, &index_name, || {
        call_context(&identity, &headers)
    })
    .await?;

    // Return empty body to match Go DefraDB behavior
    Ok(StatusCode::OK)
}

/// List all indexes across all collections (Go-compatible route).
///
/// GET /api/v0/collections/indexes
///
/// Returns a map grouped by collection name to match Go DefraDB format.
pub async fn go_list_all_indexes(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
) -> crate::Result<Json<BTreeMap<String, Vec<ListedIndexAnswer>>>> {
    let client = state.require_index()?;
    let context = call_context(&identity, &headers)?;
    Ok(Json(
        serve::list_all_indexes(client.as_ref(), &context).await?,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::error::HttpError;
    use crate::mock::{MockClient, MockQueryExecutor};
    use crate::router::AppStateBuilder;

    fn state(client: Arc<MockClient>) -> AppState {
        AppStateBuilder::new(Arc::new(MockQueryExecutor::new()), edge::testing::edge())
            .with_client(client)
            .build()
    }

    #[nuclei::test]
    async fn go_create_index_autogenerates_an_empty_name() {
        let client = Arc::new(MockClient::new());
        let request = serde_json::from_str(r#"{"Name":"","Fields":[{"Name":"name"}]}"#).unwrap();

        let Json(index) = go_create_index(
            State(state(client.clone())),
            ExtractIdentity::anonymous(),
            HeaderMap::new(),
            Path("User".to_owned()),
            Json(request),
        )
        .await
        .unwrap();

        assert_eq!(index.name, "idx_user_1");
        assert_eq!(
            client.calls_to("create_index")[0].arguments,
            vec![Some("User".to_owned()), None]
        );
    }

    const BAD_COLLECTION: &str =
        "invalid collection name '1User': must match [A-Za-z_][A-Za-z0-9_]*";

    /// A header that names a transaction no ID can be.
    fn invalid_transaction() -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-defradb-tx", "invalid".parse().unwrap());
        headers
    }

    fn body(text: &str) -> Json<CreateIndexBody> {
        Json(serde_json::from_str(text).unwrap())
    }

    /// The message of a bad request, whatever the transaction header says.
    fn refusal<T>(result: crate::Result<T>) -> String
    where
        T: std::fmt::Debug,
    {
        match result.unwrap_err() {
            HttpError::BadRequest(message) => message,
            other => panic!("{other:?}"),
        }
    }

    #[nuclei::test]
    async fn an_index_request_wrong_in_itself_is_refused_before_its_transaction_is_read() {
        let client = Arc::new(MockClient::new());
        let state = || State(state(client.clone()));
        let identity = ExtractIdentity::anonymous;
        let valid = r#"{"Fields":[{"Name":"name"}]}"#;

        let created = |collection: &str, text: &str| {
            go_create_index(
                state(),
                identity(),
                invalid_transaction(),
                Path(collection.to_owned()),
                body(text),
            )
        };
        assert_eq!(refusal(created("1User", valid).await), BAD_COLLECTION);
        assert_eq!(
            refusal(created("User", r#"{"Fields":[]}"#).await),
            "at least one field is required"
        );
        assert_eq!(
            refusal(created("User", r#"{"Fields":[{"Name":"1name"}]}"#).await),
            "invalid field name '1name': must match [A-Za-z_][A-Za-z0-9_]*"
        );

        let listed = go_list_indexes(
            state(),
            identity(),
            invalid_transaction(),
            Path("1User".to_owned()),
        )
        .await;
        assert_eq!(refusal(listed), BAD_COLLECTION);

        let deleted = |collection: &str, index: &str| {
            go_delete_index(
                state(),
                identity(),
                invalid_transaction(),
                Path((collection.to_owned(), index.to_owned())),
            )
        };
        assert_eq!(refusal(deleted("1User", "by_name").await), BAD_COLLECTION);
        assert_eq!(
            refusal(deleted("User", "by-name").await),
            "invalid index name 'by-name': must match [A-Za-z_][A-Za-z0-9_]*"
        );

        assert!(client.calls().is_empty());
    }

    #[nuclei::test]
    async fn a_valid_index_request_names_an_invalid_transaction() {
        let client = Arc::new(MockClient::new());

        let listed = go_list_indexes(
            State(state(client.clone())),
            ExtractIdentity::anonymous(),
            invalid_transaction(),
            Path("User".to_owned()),
        )
        .await;

        assert_eq!(refusal(listed), "invalid transaction id");
        assert!(client.calls().is_empty());
    }

    #[nuclei::test]
    async fn without_a_client_the_index_routes_answer_unavailable() {
        let state =
            AppStateBuilder::new(Arc::new(MockQueryExecutor::new()), edge::testing::edge()).build();

        let error =
            go_list_all_indexes(State(state), ExtractIdentity::anonymous(), HeaderMap::new())
                .await
                .unwrap_err();

        assert!(
            matches!(error, HttpError::ServiceUnavailable(_)),
            "{error:?}"
        );
    }
}
