//! The embedding status of a collection.

use axum::{
    extract::{Path, State},
    Json,
};
use db::chunk::embed::EmbeddingStatus;

use crate::error::{http_error_from_backend_message, HttpError};
use crate::identity_extractor::ExtractIdentity;
use crate::query_context::check_node_access;
use crate::router::{AppState, NodePermission};

/// How many chunks of a collection still wait for their vectors.
///
/// GET /api/v0/collections/{name}/embeddings
pub async fn embedding_status(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Path(name): Path<String>,
) -> Result<Json<EmbeddingStatus>, HttpError> {
    check_node_access(&state, &identity, NodePermission::CollectionGet).await?;
    state
        .require_schema()?
        .embedding_status(&identity.context(), &name)
        .await
        .map(Json)
        .map_err(|error| http_error_from_backend_message(error.to_string()))
}
