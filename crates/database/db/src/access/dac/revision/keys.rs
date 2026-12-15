//! Systemstore keys of the policy store. Revisions themselves are blocks,
//! keyed by their CID.

/// `<prefix><policy ID>/<revision CID>`: a revision the node holds; the value
/// is the revision's CID.
const REVISIONS: &str = "/acp/policy/revision/";

pub(super) fn revisions(policy_id: &str) -> Vec<u8> {
    format!("{REVISIONS}{policy_id}/").into_bytes()
}

pub(super) fn revision(policy_id: &str, cid: &cid::Cid) -> Vec<u8> {
    format!("{REVISIONS}{policy_id}/{cid}").into_bytes()
}

/// `<prefix><policy ID>`: a policy whose genesis the node holds; the value is
/// its ID.
const POLICIES: &str = "/acp/policy/id/";

pub(super) fn policies() -> Vec<u8> {
    POLICIES.as_bytes().to_vec()
}

pub(super) fn policy(policy_id: &str) -> Vec<u8> {
    format!("{POLICIES}{policy_id}").into_bytes()
}
