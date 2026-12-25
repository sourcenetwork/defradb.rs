//! The arguments and answers of the operations on policies, document
//! relationships and node access control.

use serde::{Deserialize, Serialize};

use crate::RelationshipChange;

/// The ID of an added policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyIdAnswer {
    #[serde(rename = "PolicyID")]
    pub policy_id: String,
}

/// A policy as a listing and a lookup answer it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PolicyAnswer {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<serde_json::Value>,
}

impl From<&acp::Policy> for PolicyAnswer {
    fn from(policy: &acp::Policy) -> Self {
        Self {
            id: policy.id.clone(),
            name: Some(policy.name.clone()),
            description: policy.attributes.get("description").cloned(),
            resources: serde_json::to_value(&policy.resources).ok(),
        }
    }
}

/// A relationship on a document. Go's client sends
/// `{"CollectionName", "DocID", "Relation", "TargetActor"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocRelationshipBody {
    #[serde(alias = "CollectionName")]
    pub collection: String,
    #[serde(alias = "DocID", alias = "docID")]
    pub doc_id: String,
    #[serde(alias = "Relation")]
    pub relation: String,
    #[serde(alias = "TargetActor", alias = "actor")]
    pub target_actor: String,
}

/// Whether an added document relationship was there already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocRelationshipAddedAnswer {
    #[serde(rename = "ExistedAlready")]
    pub existed_already: bool,
    /// Present when the change was staged in the request's transaction for
    /// a remote provider instead of applied. Go has no such answer.
    #[serde(rename = "Staged", default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<StagedAnswer>,
}

/// Whether a deleted document relationship was there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocRelationshipDeletedAnswer {
    #[serde(rename = "RecordFound")]
    pub record_found: bool,
    /// Present when the delete was staged, as for an add.
    #[serde(rename = "Staged", default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<StagedAnswer>,
}

/// A relationship change recorded as owed in the request's transaction: it
/// is sent to the remote provider after the commit, and grants or revokes
/// nothing there until the provider holds it. A staged revocation denies its
/// subject in the transaction at once, and on this node from the commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedAnswer {
    /// The change's place in the node's queue of owed changes.
    #[serde(rename = "Seq")]
    pub seq: u64,
    /// Whether the acting DID's authority was checked before staging:
    /// `false` only for an add staged while the provider could not be
    /// asked, which the provider then decides.
    #[serde(rename = "AuthorityChecked")]
    pub authority_checked: bool,
}

impl StagedAnswer {
    fn of(change: RelationshipChange) -> Option<Self> {
        match change {
            RelationshipChange::Applied { .. } => None,
            RelationshipChange::Staged {
                seq,
                authority_checked,
            } => Some(Self {
                seq,
                authority_checked,
            }),
        }
    }
}

impl From<RelationshipChange> for DocRelationshipAddedAnswer {
    fn from(change: RelationshipChange) -> Self {
        Self {
            existed_already: change.existed_already(),
            staged: StagedAnswer::of(change),
        }
    }
}

impl From<RelationshipChange> for DocRelationshipDeletedAnswer {
    fn from(change: RelationshipChange) -> Self {
        Self {
            record_found: change.record_found(),
            staged: StagedAnswer::of(change),
        }
    }
}

/// Known documents whose ownership the caller asks about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnDocumentsBody {
    pub collection: String,
    pub doc_ids: Vec<String>,
}

/// A document's ownership relative to the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnDocumentAnswer {
    pub doc_id: String,
    pub visible: bool,
    pub is_owner: bool,
    /// Ownership presence is disclosed only for an ordinarily readable document.
    pub owner_registered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnDocumentsAnswer {
    pub documents: Vec<OwnDocumentAnswer>,
}

/// The document access decision a caller previews.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocDecisionBody {
    pub actor: String,
    pub permission: String,
    #[serde(rename = "policyID", alias = "policy_id")]
    pub policy_id: String,
    #[serde(rename = "resourceName", alias = "resource_name")]
    pub resource_name: String,
    #[serde(rename = "docID", alias = "doc_id")]
    pub doc_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocDecisionAnswer {
    pub allowed: bool,
}

/// A relationship on the node. Go sends `{"Relation", "TargetActor"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeRelationshipBody {
    #[serde(rename = "Relation")]
    pub relation: String,
    #[serde(rename = "TargetActor")]
    pub target_actor: String,
}

/// A relationship on a collection's node permissions:
/// `{"Collection", "Relation", "TargetActor"}`. An omitted field reads as
/// empty, as in Go, so the core refuses it in its documented order without
/// telling whether the collection exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionRelationshipBody {
    #[serde(default, rename = "Collection")]
    pub collection: String,
    /// `reader` only.
    #[serde(default, rename = "Relation")]
    pub relation: String,
    /// A named DID, never `*`.
    #[serde(default, rename = "TargetActor")]
    pub target_actor: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePermissionAnswer {
    pub changed: bool,
}

/// Go's `client.AddActorRelationshipResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorRelationshipAddedAnswer {
    #[serde(rename = "ExistedAlready")]
    pub existed_already: bool,
}

/// Go's `client.DeleteActorRelationshipResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorRelationshipDeletedAnswer {
    #[serde(rename = "RecordFound")]
    pub record_found: bool,
}

/// Go's `client.NACStatusResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeAcpStatusAnswer {
    #[serde(rename = "Status")]
    pub status: String,
}
