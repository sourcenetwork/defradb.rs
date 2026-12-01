//! The embedding status of a collection.

use axum::{
    extract::{Path, State},
    Json,
};
use db::chunk::embed::EmbeddingStatus;

use crate::error::{http_error_from_backend_message, HttpError};
use crate::identity_extractor::ExtractIdentity;
use crate::nac_guard::require_permission;
use crate::request_scope::bound;
use crate::router::{AppState, NodePermission};

/// How many chunks of a collection still wait for their vectors.
///
/// GET /api/v0/collections/{name}/embeddings
pub async fn embedding_status(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Path(name): Path<String>,
) -> Result<Json<EmbeddingStatus>, HttpError> {
    require_permission(&state, &identity, NodePermission::CollectionGet).await?;
    bound(state.require_schema()?, &identity.context())
        .embedding_status(&name)
        .await
        .map(Json)
        .map_err(http_error_from_backend_message)
}
