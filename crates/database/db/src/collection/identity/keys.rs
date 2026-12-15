//! Systemstore keys of collection version records. The records are blocks,
//! keyed by their CID.

/// `<prefix><collection ID>/<record CID>`: a version record the node holds;
/// the value is its CID.
const VERSIONS: &str = "/acp/collection/version/";

/// `<prefix><version ID>`: the record of a version; the value is its CID.
const RECORDS: &str = "/acp/collection/record/";

pub(super) fn versions(collection_id: &str) -> Vec<u8> {
    format!("{VERSIONS}{collection_id}/").into_bytes()
}

pub(super) fn version(collection_id: &str, cid: &cid::Cid) -> Vec<u8> {
    format!("{VERSIONS}{collection_id}/{cid}").into_bytes()
}

pub(super) fn record(version_id: &str) -> Vec<u8> {
    format!("{RECORDS}{version_id}").into_bytes()
}

/// `<prefix><policy ID>`: the revision of the policy the permission engine
/// holds, set when the first collection of the policy is defined; the value
/// is the revision's CID.
const ENGINE: &str = "/acp/policy/engine/";

pub(super) fn engine(policy_id: &str) -> Vec<u8> {
    format!("{ENGINE}{policy_id}").into_bytes()
}

/// `<prefix><policy ID>/<collection ID>`: a collection of the policy; the
/// value is the collection ID.
const COLLECTIONS: &str = "/acp/policy/collection/";

pub(super) fn collections(policy_id: &str) -> Vec<u8> {
    format!("{COLLECTIONS}{policy_id}/").into_bytes()
}

pub(super) fn collection(policy_id: &str, collection_id: &str) -> Vec<u8> {
    format!("{COLLECTIONS}{policy_id}/{collection_id}").into_bytes()
}
