//! Store backups (`defra.backup.store`): created, listed and purged in the
//! node's backup directory. The core decides the caller's access
//! (`backup-store`, or development mode), and copies off the workers.

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use db::backup::ListedStoreBackup;
use serde::Deserialize;

use crate::error::HttpError;
use crate::handlers::txn_header::txn_id_from_headers;
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// The body of `POST /api/v0/storage/backups/purge`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PurgeRequest {
    /// How many of the newest backups to keep.
    keep: usize,
}

/// POST /api/v0/storage/backups: backs the store up and describes the
/// backup, or names it with why its description does not read.
pub(crate) async fn create(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
) -> crate::Result<Json<ListedStoreBackup>> {
    outside_a_transaction(&headers)?;
    let client = state.require_backup()?;
    Ok(Json(client.create_store_backup(&identity.context()).await?))
}

/// GET /api/v0/storage/backups: every backup, oldest first.
pub(crate) async fn list(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
) -> crate::Result<Json<Vec<ListedStoreBackup>>> {
    outside_a_transaction(&headers)?;
    let client = state.require_backup()?;
    Ok(Json(client.list_store_backups(&identity.context()).await?))
}

/// POST /api/v0/storage/backups/purge: deletes every backup but the `keep`
/// newest.
pub(crate) async fn purge(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Json(request): Json<PurgeRequest>,
) -> crate::Result<()> {
    outside_a_transaction(&headers)?;
    let client = state.require_backup()?;
    Ok(client
        .purge_store_backups(&identity.context(), request.keep)
        .await?)
}

/// A store backup is of the whole store, never of a transaction's view.
fn outside_a_transaction(headers: &HeaderMap) -> crate::Result<()> {
    match txn_id_from_headers(headers)? {
        Some(_) => Err(HttpError::BadRequest(
            "store backups do not run in a transaction".into(),
        )),
        None => Ok(()),
    }
}
