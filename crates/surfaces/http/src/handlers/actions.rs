use axum::{extract::State, Json};
use db::client::serve;
use defra_core::ActionExecution;

use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// List actions that are still running or ended with an error.
pub async fn list_actions(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<Vec<ActionExecution>>> {
    let client = state.require_collection_mgmt()?;
    Ok(Json(
        serve::list_actions(client.as_ref(), &identity.context()).await?,
    ))
}
