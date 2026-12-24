//! Document policies and peers: fetching a policy from connected peers over
//! the policy exchange, and what each peer last refused of what this node
//! sent it.

use axum::{extract::State, Json};
use defra_p2p_adapter::policy_status::{PolicyExchangeStatus, PolicyFetch};
use serde::Deserialize;

use super::map_p2p_bad_request;
use crate::identity_extractor::ExtractIdentity;
use crate::request_scope::bound;
use crate::router::{peer, AppState};

/// Which policy to fetch.
#[derive(Debug, Clone, Deserialize)]
pub struct FetchPolicyRequest {
    #[serde(rename = "PolicyID")]
    pub policy_id: String,
}

/// Ask every connected peer for a document policy; what each answered.
///
/// POST /api/v0/p2p/policies/fetch
pub async fn fetch_policy(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(body): Json<FetchPolicyRequest>,
) -> crate::Result<Json<Vec<PolicyFetch>>> {
    let p2p = bound(state.require_p2p()?, &identity.context());
    Ok(Json(
        peer::fetch_policy(&*p2p, &body.policy_id)
            .await
            .map_err(map_p2p_bad_request)?,
    ))
}

/// The last policy exchange with each peer, per policy.
///
/// GET /api/v0/p2p/policies
pub async fn policy_exchange_status(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<Vec<PolicyExchangeStatus>>> {
    let p2p = bound(state.require_p2p()?, &identity.context());
    Ok(Json(
        peer::policy_exchange_status(&*p2p)
            .await
            .map_err(map_p2p_bad_request)?,
    ))
}
