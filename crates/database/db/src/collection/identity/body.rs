use cid::Cid;
use serde::{Deserialize, Serialize};

use crate::access::signed::Signed;

/// What one version of a collection with a policy says, before its owner
/// signs it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionBody {
    /// The collection ID, which commits to the owner, policy and nonce.
    pub collection: String,
    /// The version ID: the CID of the version's definition.
    pub version: String,
    pub policy: String,
    /// The policy resource the collection maps to.
    pub resource: String,
    /// The policy revision the version is on.
    pub revision: Cid,
    /// The version record this one follows; absent on the first version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<Cid>,
    /// The collection's owner, who signs every version.
    pub owner: String,
}

/// A collection version as stored and exchanged. A bump names one by CID.
pub type CollectionVersionRecord = Signed<VersionBody>;
