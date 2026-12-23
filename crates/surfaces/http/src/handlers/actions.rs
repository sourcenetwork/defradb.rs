use axum::{extract::State, Json};
use defra_core::ActionExecution;

use crate::identity_extractor::ExtractIdentity;
use crate::request_scope::bound;
use crate::router::AppState;

/// List actions that are still running or ended with an error.
pub async fn list_actions(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<Vec<ActionExecution>>> {
    let actions = bound(state.require_collection_mgmt()?, &identity.context())
        .list_actions()
        .await
        .map_err(crate::error::internal_operation)?;
    Ok(Json(actions))
}
