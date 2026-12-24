//! What the policy exchange reports to the node's P2P operations: a fetch of
//! a policy from connected peers, and what each peer last refused of what
//! this node sent it. Kept apart from the exchange itself, which needs pinc,
//! so every P2P operations implementation can name them.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// One record or operation a peer refused, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    #[serde(rename = "CID")]
    pub cid: String,
    #[serde(rename = "Reason")]
    pub reason: String,
}

/// What the node knows of one peer's copy of one policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyExchangeStatus {
    #[serde(rename = "Peer")]
    pub peer: String,
    #[serde(rename = "PolicyID")]
    pub policy_id: String,
    /// Seconds since the last exchange ended; absent before the first.
    #[serde(
        rename = "SecondsAgo",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub seconds_ago: Option<u64>,
    /// Why the last exchange failed; absent when it succeeded.
    #[serde(rename = "Error", default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What the peer refused of what this node sent it last.
    #[serde(rename = "Refused", default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<Refusal>,
}

/// What one peer answered a fetch of a policy with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyFetch {
    #[serde(rename = "Peer")]
    pub peer: String,
    /// The revisions, version records and operations stored from its answer.
    #[serde(rename = "Revisions")]
    pub revisions: usize,
    #[serde(rename = "Versions")]
    pub versions: usize,
    #[serde(rename = "Operations")]
    pub operations: usize,
    /// What this node refused of the answer.
    #[serde(rename = "Refused", default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<Refusal>,
    /// Why the peer gave nothing.
    #[serde(rename = "Error", default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The exchange as the node's P2P operations reach it.
#[async_trait]
pub trait PolicyExchanges: Send + Sync {
    /// Ask every connected peer for `policy_id` and take in what it answers.
    async fn fetch_policy(&self, policy_id: &str) -> Vec<PolicyFetch>;

    /// The last exchange with each peer, per policy.
    fn exchange_status(&self) -> Vec<PolicyExchangeStatus>;

    /// Why each of `collections` (every one when empty) can never reach a
    /// peer, when that is known already.
    async fn unreplicable(&self, collections: &[String]) -> Vec<String>;
}
