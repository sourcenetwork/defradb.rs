use cid::Cid;
use relationship_log::{Action, Bump, Create, Link, Operation, Subject, Tuple};
use serde::{Deserialize, Serialize};

use super::body::{ActionBody, SubjectBody, TupleBody};
use super::error::{RelationshipError, Result};
use crate::collection::identity::AcpDomain;

/// An operation the node holds, as its index keeps it: verified once when it
/// was stored, so judging the log reads no block and checks no signature.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldOperation {
    pub author: String,
    /// The DID whose key signed it: the author, or the node attesting it.
    pub signer: String,
    pub parents: Vec<Cid>,
    pub action: ActionBody,
    /// The CID of the operation document.
    pub document: Cid,
    /// One more than the highest of its parents: the head set's priority.
    pub height: u64,
}

/// Who wrote a held operation and who signed it, read without the rest:
/// an operation names every head its writer saw as a parent, so a whole
/// one can be large.
#[derive(Deserialize)]
pub(super) struct Authorship {
    pub(super) author: String,
    pub(super) signer: String,
}

/// A held operation's height, read without the rest.
#[derive(Deserialize)]
pub(super) struct Height {
    pub(super) height: u64,
}

impl HeldOperation {
    pub(super) fn encode(&self) -> Result<Vec<u8>> {
        serde_ipld_dagcbor::to_vec(self).map_err(|e| RelationshipError::Judge {
            policy_id: String::new(),
            reason: format!("failed to encode a held operation: {e}"),
        })
    }

    pub(super) fn decode(policy_id: &str, bytes: &[u8]) -> Result<Self> {
        serde_ipld_dagcbor::from_slice(bytes).map_err(|e| RelationshipError::Judge {
            policy_id: policy_id.to_owned(),
            reason: format!("a held operation does not decode: {e}"),
        })
    }

    /// The operation as the rules read it.
    pub(super) fn operation(&self, cid: Cid) -> Operation<AcpDomain> {
        Operation {
            id: cid,
            author: self.author.clone(),
            parents: self.parents.clone(),
            action: action(&self.action),
        }
    }
}

pub(super) fn tuple(body: &TupleBody) -> Tuple<AcpDomain> {
    Tuple {
        object: body.object.clone(),
        relation: body.relation.clone(),
        subject: match &body.subject {
            SubjectBody::Actor(actor) => Subject::Actor(actor.clone()),
            SubjectBody::Userset { object, relation } => Subject::Userset {
                object: object.clone(),
                relation: relation.clone(),
            },
        },
    }
}

fn action(body: &ActionBody) -> Action<AcpDomain> {
    match body {
        ActionBody::Grant(body) => Action::Grant(tuple(body)),
        ActionBody::Revoke(body) => Action::Revoke(tuple(body)),
        ActionBody::Create(create) => Action::Create(Create {
            object: create.object.clone(),
            collection: create.collection.clone(),
            links: create
                .links
                .iter()
                .map(|link| Link {
                    relation: link.relation.clone(),
                    object: link.object.clone(),
                })
                .collect(),
        }),
        ActionBody::Bump(bump) => Action::Bump(Bump {
            collection: bump.collection.clone(),
            version: bump.version,
        }),
    }
}
