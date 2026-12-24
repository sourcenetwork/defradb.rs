//! A policy revision built and signed by its owner, away from any node: the
//! record a client submits, and any node, or any peer of one, stores as the
//! same revision of the same policy.

use cid::Cid;

use super::{policy_id, PolicyRevision, RevisionBody};
use crate::access::signed::{SignedError, Signer};

/// The nonce a genesis carries when its owner names none. Signatures are
/// deterministic, so the same owner and text with this nonce make the same
/// record, and the same policy ID, wherever they are signed; an owner who
/// wants a second policy from the same text names another nonce.
pub const DEFAULT_NONCE: &str = "";

/// A signed revision, encoded as a node takes it, with its CID and the ID
/// of the policy it belongs to.
#[derive(Clone, Debug)]
pub struct SignedRevision {
    pub record: Vec<u8>,
    pub cid: Cid,
    pub policy_id: String,
    pub revision: PolicyRevision,
}

impl SignedRevision {
    fn of<F>(revision: PolicyRevision, policy: F) -> Result<Self, SignedError>
    where
        F: FnOnce(&Cid) -> String,
    {
        let (cid, record) = revision.block()?;
        Ok(Self {
            policy_id: policy(&cid),
            record,
            cid,
            revision,
        })
    }
}

/// The genesis of a policy defined by `definition`, owned and signed by
/// `signer`, with `nonce`.
pub fn sign_genesis(
    signer: &Signer,
    nonce: &str,
    definition: &str,
) -> Result<SignedRevision, SignedError> {
    let revision = PolicyRevision::sign(
        RevisionBody::genesis(signer.did(), nonce, definition),
        signer,
    )?;
    SignedRevision::of(revision, |cid| policy_id(cid, nonce))
}

/// A revision of `policy` following `follows`, defined by `definition`,
/// signed by `signer`, who must be the policy's owner for a node to take it.
pub fn sign_revision(
    signer: &Signer,
    policy: &str,
    follows: Cid,
    definition: &str,
) -> Result<SignedRevision, SignedError> {
    let revision = PolicyRevision::sign(
        RevisionBody::following(policy, follows, signer.did(), definition),
        signer,
    )?;
    SignedRevision::of(revision, |_| policy.to_owned())
}
