use serde::{Deserialize, Serialize};

/// Where a held relationship operation stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OperationState {
    /// It counts.
    Valid,
    /// It was authorized when written, and something it relied on was
    /// withdrawn by an operation that had not seen it.
    Void,
    /// Its own causal past does not authorize it. It is kept, and never
    /// counts.
    Refused,
}

/// One operation of a policy's relationship log a node holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelationshipOperationInfo {
    /// The CID of the operation's signed collection block.
    #[serde(rename = "CID")]
    pub cid: String,
    #[serde(rename = "Author")]
    pub author: String,
    /// The operations its author had seen.
    #[serde(rename = "Parents")]
    pub parents: Vec<String>,
    /// `{"Grant": ...}`, `{"Revoke": ...}`, `{"Create": ...}` or `{"Bump": ...}`.
    #[serde(rename = "Action")]
    pub action: serde_json::Value,
    #[serde(rename = "State")]
    pub state: OperationState,
    /// Never void, whatever arrives later.
    #[serde(rename = "Final")]
    pub is_final: bool,
}

/// What bumping a collection recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionBumpInfo {
    #[serde(rename = "Collection")]
    pub collection: String,
    /// The CID of the collection's new version record.
    #[serde(rename = "Version")]
    pub version: String,
    /// The CID of the policy revision the collection moved to.
    #[serde(rename = "Revision")]
    pub revision: String,
    /// The CID of the bump operation.
    #[serde(rename = "Operation")]
    pub operation: String,
}
