//! Pruning a collection's history to its `@retention(maxDepth: N)`.

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use db::client::serve;
use db::client::wire::CountAnswer;

use super::txn_header::call_context;
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// Prune each document's history in the collection to the collection's
/// `@retention(maxDepth: N)`. Checked against the node permission of a
/// collection truncate. A transaction header reaches the database, which
/// refuses a prune inside a transaction.
///
/// POST /api/v0/collections/{name}/history/prune
pub async fn prune_history(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> crate::Result<Json<CountAnswer>> {
    let context = call_context(&identity, &headers)?;
    let client = state.require_collection_mgmt()?;
    Ok(Json(
        serve::prune_history(client.as_ref(), &context, &name).await?,
    ))
}
