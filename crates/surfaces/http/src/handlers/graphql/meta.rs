//! Meta endpoint handlers (health check, version, schema).

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};

use crate::identity_extractor::ExtractIdentity;
use crate::query_context::check_node_access;
use crate::router::{AppState, NodePermission};

/// Health check response.
pub async fn health_check() -> impl IntoResponse {
    Json("Healthy")
}

/// Version endpoint handler.
///
/// Returns full version info including Go compatibility metadata.
pub async fn version() -> Json<defra_version::VersionInfo> {
    Json(db::client::serve::version())
}

/// Schema endpoint handler.
///
/// Returns the GraphQL schema as plain text.
///
/// Requires `CollectionGet` permission when NAC is enabled.
pub async fn schema(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<impl IntoResponse> {
    check_node_access(&state, &identity, NodePermission::CollectionGet).await?;

    let sdl = db::client::serve::schema(state.executor.as_ref()).await?;
    Ok((StatusCode::OK, sdl))
}
