//! What two nodes exchange about one document policy: its revisions, the
//! signed version records of its collections, and its relationship log's
//! operations, each as the bytes its signer signed. Sent whole the first
//! time; afterwards only the operations the receiver's heads do not reach.

use cid::Cid;
use serde::{Deserialize, Serialize};

use crate::access::relationships::{FirstBlock, OperationBlocks};

/// One operation's two blocks, as exchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundledOperation {
    #[serde(with = "serde_bytes")]
    pub block: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub document: Vec<u8>,
}

impl From<BundledOperation> for OperationBlocks {
    fn from(op: BundledOperation) -> Self {
        Self {
            block: op.block,
            document: op.document,
        }
    }
}

/// A policy's records and operations, from one node.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyBundle {
    pub policy_id: String,
    /// Every revision the sender holds, void ones included.
    pub revisions: Vec<serde_bytes::ByteBuf>,
    /// Every version record of the policy's collections the sender holds.
    pub versions: Vec<serde_bytes::ByteBuf>,
    /// The operations the sender holds outside the causal past of the heads
    /// it was given, parents before children. Refused ones are included:
    /// they are held, and later operations may name them as parents.
    pub operations: Vec<BundledOperation>,
    /// The first block of each document a create among `operations`
    /// creates, when the sender holds it: it binds the document to its
    /// creator on a peer that may not read the document.
    #[serde(default)]
    pub first_blocks: Vec<FirstBlock>,
    /// The heads of the sender's log.
    pub heads: Vec<Cid>,
}

impl PolicyBundle {
    pub fn encode(&self) -> crate::Result<Vec<u8>> {
        serde_ipld_dagcbor::to_vec(self)
            .map_err(|e| crate::Error::Serialization(format!("a policy bundle: {e}")))
    }

    pub fn decode(bytes: &[u8]) -> crate::Result<Self> {
        serde_ipld_dagcbor::from_slice(bytes)
            .map_err(|e| crate::Error::Serialization(format!("a policy bundle: {e}")))
    }

    /// Whether it carries nothing.
    pub fn is_empty(&self) -> bool {
        self.revisions.is_empty() && self.versions.is_empty() && self.operations.is_empty()
    }
}

/// What taking a bundle in did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReceivedBundle {
    /// Whether the node held no genesis of the policy before and holds it now.
    pub policy_arrived: bool,
    pub revisions_stored: Vec<Cid>,
    pub versions_stored: Vec<Cid>,
    /// Revisions and versions whose history, policy revision or collection
    /// is not held yet: not stored, taken again when they come with it.
    pub waiting: Vec<Cid>,
    /// Operations stored, waiting ones they released included.
    pub operations_stored: Vec<Cid>,
    /// Documents whose create was stored.
    pub created: Vec<String>,
    /// Records and operations wrong on their own, never stored: each one's
    /// CID and why.
    pub rejected: Vec<(String, String)>,
}

impl ReceivedBundle {
    /// Whether anything was stored.
    pub fn stored_anything(&self) -> bool {
        self.policy_arrived
            || !self.revisions_stored.is_empty()
            || !self.versions_stored.is_empty()
            || !self.operations_stored.is_empty()
    }
}
