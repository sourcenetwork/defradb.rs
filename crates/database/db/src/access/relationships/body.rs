use cid::Cid;
use serde::{Deserialize, Serialize};

use crate::access::signed::Signed;

/// Who an operation gives a relation to: an actor (a DID, or `*` for every
/// actor), or the members of a relation on another object. An empty
/// relation names the object itself, as a link from one document to
/// another does.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SubjectBody {
    Actor(String),
    Userset { object: String, relation: String },
}

/// (object, relation, subject).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TupleBody {
    pub object: String,
    pub relation: String,
    pub subject: SubjectBody,
}

/// A document the created one links to through a field bound to `relation`,
/// of the policy resource `resource`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkBody {
    pub relation: String,
    pub object: String,
    pub resource: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateBody {
    /// The document's ID.
    pub object: String,
    /// The ID of the collection the document is in.
    pub collection: String,
    pub links: Vec<LinkBody>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BumpBody {
    /// The ID of the collection that moves.
    pub collection: String,
    /// The CID of the collection version record it moves to.
    pub version: Cid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionBody {
    Grant(TupleBody),
    Revoke(TupleBody),
    Create(CreateBody),
    Bump(BumpBody),
}

impl ActionBody {
    /// Whether the action can take something away from other operations:
    /// a revocation cancels grants, a bump withdraws a revision.
    pub fn withdraws(&self) -> bool {
        matches!(self, Self::Revoke(_) | Self::Bump(_))
    }
}

/// The operation document: what an operation does, and who does it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationBody {
    pub policy: String,
    /// The DID the operation is by.
    pub author: String,
    pub action: ActionBody,
}

/// The collection block: the one operation document it links and the
/// operations its author had seen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockBody {
    pub policy: String,
    /// The CID of the operation document's body: what the document says, so
    /// the two signatures can be made at once. The document is signed by the
    /// same key.
    pub operation: Cid,
    /// The heads of the log when the operation was written, in CID order.
    pub parents: Vec<Cid>,
}

/// An operation document as stored and exchanged.
pub type OperationDocument = Signed<OperationBody>;

/// A collection block as stored and exchanged. Its CID is the operation's
/// identity.
pub type OperationBlock = Signed<BlockBody>;

/// The CID of `body`'s encoding, which a collection block links.
pub fn body_cid(body: &OperationBody) -> Result<Cid, crate::access::signed::SignedError> {
    let bytes = OperationDocument::signed_bytes(body)?;
    defra_core::block::generate_cid_from_bytes(&bytes)
        .map_err(|e| crate::access::signed::SignedError::Encode(e.to_string()))
}
