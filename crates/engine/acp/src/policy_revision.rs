use serde::{Deserialize, Serialize};

/// Where a held revision stands under the fork rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RevisionState {
    /// The last revision in force.
    Current,
    /// In force, with a later revision after it.
    InForce,
    /// It lost a fork, or follows a revision that did.
    Void,
    /// The node does not hold every revision it follows.
    Detached,
}

/// One revision of a policy a node holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRevisionInfo {
    #[serde(rename = "PolicyID")]
    pub policy_id: String,
    /// The CID of the signed revision.
    #[serde(rename = "CID")]
    pub cid: String,
    /// The revision it follows; absent on the genesis.
    #[serde(rename = "Follows", default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<String>,
    /// The policy's owner, who signed the revision.
    #[serde(rename = "Owner")]
    pub owner: String,
    #[serde(rename = "State")]
    pub state: RevisionState,
    /// Another held revision follows the one this follows: the owner forked
    /// the policy here, and the fork rule settled which side is in force.
    #[serde(rename = "Forked", default, skip_serializing_if = "std::ops::Not::not")]
    pub forked: bool,
}
