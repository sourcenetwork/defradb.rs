//! Removing the Blob pieces no stored version names (`defra.piece.gc`).

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use serde::Serialize;

use crate::error::HttpError;
use crate::handlers::txn_header::txn_id_from_headers;
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// What a sweep removed.
#[derive(Serialize)]
pub(crate) struct Swept {
    /// Pieces and lists.
    removed: u64,
    /// The bytes they took in the store.
    freed: u64,
}

/// POST /api/v0/pieces/gc
pub(crate) async fn sweep(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
) -> crate::Result<Json<Swept>> {
    if txn_id_from_headers(&headers)?.is_some() {
        return Err(HttpError::BadRequest(
            "piece sweep cannot run in a transaction".into(),
        ));
    }
    let swept = state
        .require_blob_uploads()?
        .sweep_pieces(&identity.context())
        .await?;
    Ok(Json(Swept {
        removed: swept.removed,
        freed: swept.freed,
    }))
}
