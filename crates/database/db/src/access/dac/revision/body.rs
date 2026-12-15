use cid::Cid;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::access::signed::Signed;

/// What a policy revision says, before its owner signs it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionBody {
    /// The policy the revision belongs to; absent on the genesis, whose CID
    /// the ID is derived from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    /// The revision this one follows; absent on the genesis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<Cid>,
    /// The owner's nonce; on the genesis only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    /// The DID of the policy's owner, who signs every revision.
    pub owner: String,
    /// The policy text, as published.
    pub definition: String,
}

impl RevisionBody {
    pub fn genesis(owner: &str, nonce: &str, definition: &str) -> Self {
        Self {
            policy: None,
            follows: None,
            nonce: Some(nonce.to_owned()),
            owner: owner.to_owned(),
            definition: definition.to_owned(),
        }
    }

    pub fn following(policy: &str, follows: Cid, owner: &str, definition: &str) -> Self {
        Self {
            policy: Some(policy.to_owned()),
            follows: Some(follows),
            nonce: None,
            owner: owner.to_owned(),
            definition: definition.to_owned(),
        }
    }

    /// A genesis names no policy and follows nothing; every other revision
    /// names both and carries no nonce.
    pub fn is_well_formed(&self) -> bool {
        match (&self.policy, &self.follows, &self.nonce) {
            (None, None, Some(_)) => true,
            (Some(_), Some(_), None) => true,
            _ => false,
        }
    }
}

/// A policy revision as stored and exchanged.
pub type PolicyRevision = Signed<RevisionBody>;

/// The ID of the policy whose genesis has CID `genesis` and nonce `nonce`.
pub fn policy_id(genesis: &Cid, nonce: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"defra.acp.policy\0");
    hasher.update(genesis.to_bytes());
    hasher.update(b"\0");
    hasher.update(nonce.as_bytes());
    hex::encode(hasher.finalize())
}
