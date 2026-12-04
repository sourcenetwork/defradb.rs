use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::error::{http_error_from_backend_error, http_error_from_backend_message, HttpError};
use crate::identity_extractor::ExtractIdentity;
use crate::nac_guard::require_permission;
use crate::router::{AppState, NodePermission};

/// Query parameters for block verify-signature (Go-compatible).
#[derive(Debug, Deserialize)]
pub struct VerifySignatureParams {
    pub cid: String,
    #[serde(rename = "public-key")]
    pub public_key: String,
    #[serde(rename = "type")]
    pub key_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SignedBlockParams {
    pub cid: String,
}

#[derive(Debug, Serialize)]
pub struct SignedBlockResponse {
    pub cid: String,
    pub block: String,
    pub signature: String,
}

/// Return canonical signed-block material after document ACP authorization.
/// The client must still verify both CIDs and the signature locally.
pub async fn signed_block(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Query(params): Query<SignedBlockParams>,
) -> Result<Json<SignedBlockResponse>, HttpError> {
    require_permission(&state, &identity, NodePermission::SignatureVerify).await?;
    let (block_bytes, signature_bytes) = state
        .require_block()?
        .signed_block_bytes(&identity.context(), &params.cid)
        .await
        .map_err(http_error_from_backend_error)?;
    let encoder = base64::engine::general_purpose::STANDARD;
    Ok(Json(SignedBlockResponse {
        cid: params.cid,
        block: encoder.encode(block_bytes),
        signature: encoder.encode(signature_bytes),
    }))
}

/// Verify the signature of a block.
///
/// GET `/api/v0/block/verify-signature?cid=<cid>&public-key=<key>&type=<type>`
///
/// Requires `SignatureVerify` permission when NAC is enabled.
pub async fn verify_signature(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Query(params): Query<VerifySignatureParams>,
) -> Result<StatusCode, HttpError> {
    require_permission(&state, &identity, NodePermission::SignatureVerify).await?;

    let client = state.require_block()?;
    let key_type = key_type(params.key_type.as_deref())?;
    client
        .verify_block_signature(
            &identity.context(),
            &params.cid,
            &params.public_key,
            key_type,
        )
        .await
        .map_err(http_error_from_backend_error)?;
    Ok(StatusCode::OK)
}

/// The key type `name` names; secp256k1 when it names none.
fn key_type(name: Option<&str>) -> Result<crypto::KeyType, HttpError> {
    match name.unwrap_or("secp256k1") {
        "ed25519" => Ok(crypto::KeyType::Ed25519),
        "secp256k1" => Ok(crypto::KeyType::Secp256k1),
        "secp256r1" => Ok(crypto::KeyType::Secp256r1),
        other => Err(http_error_from_backend_message(format!(
            "unsupported key type: {other}"
        ))),
    }
}

#[cfg(test)]
#[path = "block_tests.rs"]
mod tests;
