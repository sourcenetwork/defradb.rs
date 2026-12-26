//! Batch signing HTTP handlers.
//!
//! These endpoints allow the Go indexer to drive batch CID collection
//! and signing over the HTTP API:
//!   POST /api/v0/batch/start  — begin collecting CIDs
//!   POST /api/v0/batch/sign   — sign collected CIDs, return BatchSignature
//!   POST /api/v0/batch/verify — verify a BatchSignature against CIDs

use axum::extract::State;
use axum::Json;
use db::client::wire::{hex_bytes as hex_serde, BatchVerifyBody};
use serde::Serialize;

use crate::error::HttpError;
use crate::identity_extractor::ExtractIdentity;
use crate::query_context::resolve_signing_config;
use crate::router::AppState;

/// POST /api/v0/batch/start
///
/// Starts (or resets) batch CID collection for the caller's identity.
pub async fn batch_start(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<()>> {
    let config = resolve_signing_config(&state, &identity)
        .ok_or_else(|| HttpError::BadRequest("no signing identity available".into()))?;

    defra_core::batch_signing::batch_start(&config.public_key_hex);

    Ok(Json(()))
}

/// Response from the batch sign endpoint.
#[derive(Serialize)]
pub struct BatchSignResponse {
    pub sig_type: String,
    pub identity: String,
    #[serde(with = "hex_serde")]
    pub value: Vec<u8>,
    #[serde(with = "hex_serde")]
    pub merkle_root: Vec<u8>,
    pub cid_count: usize,
}

/// POST /api/v0/batch/sign
///
/// Takes all collected CIDs for the caller's identity, computes a Merkle
/// root, signs it, and returns the batch signature as JSON.
pub async fn batch_sign(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<BatchSignResponse>> {
    let config = resolve_signing_config(&state, &identity)
        .ok_or_else(|| HttpError::BadRequest("no signing identity available".into()))?;

    let cids = defra_core::batch_signing::batch_take_cids(&config.public_key_hex)
        .ok_or_else(|| HttpError::BadRequest("no batch session active".into()))?;

    if cids.is_empty() {
        return Err(HttpError::BadRequest("batch has no CIDs".into()));
    }

    let sig = crypto::batch::sign_batch(&cids, &config)
        .map_err(|e| HttpError::Internal(format!("batch sign failed: {}", e)))?;

    Ok(Json(BatchSignResponse {
        sig_type: sig.sig_type,
        identity: sig.identity,
        value: sig.value,
        merkle_root: sig.merkle_root,
        cid_count: sig.cid_count,
    }))
}

/// POST /api/v0/batch/verify
///
/// Verifies a batch signature against the provided CID list.
pub async fn batch_verify(Json(body): Json<BatchVerifyBody>) -> crate::Result<Json<()>> {
    db::client::serve::verify_batch(body)?;
    Ok(Json(()))
}
