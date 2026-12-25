use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use db::client::wire::SignedBlockAnswer;
use serde::Deserialize;

use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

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

/// Return canonical signed-block material after document ACP authorization.
/// The client must still verify both CIDs and the signature locally.
pub async fn signed_block(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Query(params): Query<SignedBlockParams>,
) -> crate::Result<Json<SignedBlockAnswer>> {
    let answer = db::client::serve::signed_block(
        state.require_block()?.as_ref(),
        &identity.context(),
        &params.cid,
    )
    .await?;
    Ok(Json(answer))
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
) -> crate::Result<StatusCode> {
    db::client::serve::verify_block_signature(
        state.require_block()?.as_ref(),
        &identity.context(),
        &params.cid,
        &params.public_key,
        params.key_type.as_deref(),
    )
    .await?;
    Ok(StatusCode::OK)
}

#[cfg(test)]
#[path = "block_tests.rs"]
mod tests;
