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
    /// Signed by a node for its author, whose key it did not hold: no peer
    /// takes it, so it never leaves this node. Absent when the author signed.
    #[serde(
        rename = "Attested",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub attested: bool,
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

/// An operation of a policy's relationship log the node holds back until
/// its causal past arrives: it is in no judgement yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaitingOperationInfo {
    #[serde(rename = "CID")]
    pub cid: String,
    #[serde(rename = "Author")]
    pub author: String,
    #[serde(rename = "Parents")]
    pub parents: Vec<String>,
    /// As [`RelationshipOperationInfo::action`].
    #[serde(rename = "Action")]
    pub action: serde_json::Value,
}

/// What a policy's valid operations give now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RelationshipView {
    /// Every tuple a valid grant gives that no valid revocation cancels:
    /// `{"Object", "Relation", "Subject"}`, the subject `{"Actor": did}` or
    /// `{"Userset": {"Object", "Relation"}}`.
    #[serde(rename = "Tuples")]
    pub tuples: Vec<serde_json::Value>,
    /// The owner of every collection, and of every document whose create
    /// counts.
    #[serde(rename = "Owners")]
    pub owners: Vec<ObjectOwner>,
}

/// An object and the actor it is bound to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectOwner {
    #[serde(rename = "Object")]
    pub object: String,
    #[serde(rename = "Owner")]
    pub owner: String,
}
