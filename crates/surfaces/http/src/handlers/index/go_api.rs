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
    let context = call_context(&identity, &headers)?;
    Ok(Json(
        serve::create_index(client.as_ref(), &context, &collection, &request).await?,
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
    let context = call_context(&identity, &headers)?;
    Ok(Json(
        serve::list_indexes(client.as_ref(), &context, &collection).await?,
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
    let context = call_context(&identity, &headers)?;
    serve::delete_index(client.as_ref(), &context, &collection, &index_name).await?;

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

    #[nuclei::test]
    async fn go_create_index_refuses_an_invalid_collection_before_the_core() {
        let client = Arc::new(MockClient::new());
        let request = serde_json::from_str(r#"{"Fields":[{"Name":"name"}]}"#).unwrap();

        let error = go_create_index(
            State(state(client.clone())),
            ExtractIdentity::anonymous(),
            HeaderMap::new(),
            Path("1User".to_owned()),
            Json(request),
        )
        .await
        .unwrap_err();

        assert!(matches!(error, HttpError::BadRequest(_)), "{error:?}");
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
