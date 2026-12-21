//! Systemstore keys of the documents under a document policy.

const ROOT: &str = "/acp/doc/";

/// `<policy>/`: every document of the policy.
pub(super) fn documents(policy_id: &str) -> Vec<u8> {
    format!("{ROOT}{policy_id}/").into_bytes()
}

fn document(policy_id: &str, doc_id: &str) -> String {
    format!("{ROOT}{policy_id}/{doc_id}/")
}

/// `<policy>/<doc>/home`: the document's collection and short ID, as
/// `<collection short ID>:<doc short ID>`.
pub(super) fn home(policy_id: &str, doc_id: &str) -> Vec<u8> {
    format!("{}home", document(policy_id, doc_id)).into_bytes()
}

/// `<policy>/<doc>/b/<cid>`: a stored block's record.
pub(super) fn blocks(policy_id: &str, doc_id: &str) -> Vec<u8> {
    format!("{}b/", document(policy_id, doc_id)).into_bytes()
}

pub(super) fn block(policy_id: &str, doc_id: &str, cid: &cid::Cid) -> Vec<u8> {
    format!("{}b/{cid}", document(policy_id, doc_id)).into_bytes()
}

/// `<policy>/<doc>/v/<cid>`: a stored block's verdict.
pub(super) fn verdicts(policy_id: &str, doc_id: &str) -> Vec<u8> {
    format!("{}v/", document(policy_id, doc_id)).into_bytes()
}

pub(super) fn verdict(policy_id: &str, doc_id: &str, cid: &cid::Cid) -> Vec<u8> {
    format!("{}v/{cid}", document(policy_id, doc_id)).into_bytes()
}

/// `/acp/keywait/<doc>`: the document's last rebuild waited for a key, so
/// its state is not yet the merge of its valid blocks.
pub(crate) fn key_wait(doc_id: &str) -> Vec<u8> {
    format!("/acp/keywait/{doc_id}").into_bytes()
}

/// `/acp/void/<doc>/<cid>`: a block of the document that does not count, a
/// composite or a field block it links, which history reads leave out.
pub(crate) fn void(doc_id: &str, cid: &cid::Cid) -> Vec<u8> {
    format!("/acp/void/{doc_id}/{cid}").into_bytes()
}

/// `/acp/apart/<doc short ID>/`: the refused blocks of a document kept
/// apart, no heads of it, sent to peers with it.
pub(crate) fn apart_blocks(doc_short_id: u64) -> Vec<u8> {
    format!("/acp/apart/{doc_short_id:020}/").into_bytes()
}

pub(super) fn apart(doc_short_id: u64, cid: &cid::Cid) -> Vec<u8> {
    format!("/acp/apart/{doc_short_id:020}/{cid}").into_bytes()
}
