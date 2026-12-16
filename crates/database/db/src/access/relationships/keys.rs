//! Systemstore keys of a policy's relationship collection. The operation
//! documents and collection blocks themselves are blocks, keyed by their CID.

const ROOT: &str = "/acp/rel/";

fn under(policy_id: &str, family: &str) -> String {
    format!("{ROOT}{policy_id}/{family}/")
}

/// `<policy>/op/<block CID>`: an operation the node holds, its whole causal
/// past held too; the value is its [`super::HeldOperation`].
pub(super) fn operations(policy_id: &str) -> Vec<u8> {
    under(policy_id, "op").into_bytes()
}

pub(super) fn operation(policy_id: &str, cid: &cid::Cid) -> Vec<u8> {
    format!("{}{cid}", under(policy_id, "op")).into_bytes()
}

/// `<policy>/refused/<block CID>`: a held operation its own causal past does
/// not authorize. It is kept, set apart, and never counts.
pub(super) fn refusals(policy_id: &str) -> Vec<u8> {
    under(policy_id, "refused").into_bytes()
}

pub(super) fn refused(policy_id: &str, cid: &cid::Cid) -> Vec<u8> {
    format!("{}{cid}", under(policy_id, "refused")).into_bytes()
}

/// `<policy>/heads`: the log's heads, one head set.
pub(super) fn heads(policy_id: &str) -> Vec<u8> {
    format!("{ROOT}{policy_id}/heads").into_bytes()
}

/// `<policy>/withdrawals`: the last operation that withdrew something. Every
/// judge reads it validated and one storing a revocation or a bump writes it,
/// so a judge never lands beside a withdrawal it did not see.
pub(super) fn withdrawals(policy_id: &str) -> Vec<u8> {
    format!("{ROOT}{policy_id}/withdrawals").into_bytes()
}

/// `<policy>/wait/<block CID>`: an operation whose causal past is not all
/// held yet; the value is its operation document's CID.
pub(super) fn waiting(policy_id: &str) -> Vec<u8> {
    under(policy_id, "wait").into_bytes()
}

pub(super) fn waits(policy_id: &str, cid: &cid::Cid) -> Vec<u8> {
    format!("{}{cid}", under(policy_id, "wait")).into_bytes()
}

/// `<policy>/creator/<object>`: the creator a document is bound to, written
/// with its first block; the value is the DID.
pub(super) fn creators(policy_id: &str) -> Vec<u8> {
    under(policy_id, "creator").into_bytes()
}

pub(super) fn creator(policy_id: &str, object: &str) -> Vec<u8> {
    format!("{}{object}", under(policy_id, "creator")).into_bytes()
}

/// The object a creator key names.
pub(super) fn creator_object<'k>(policy_id: &str, key: &'k [u8]) -> Option<&'k [u8]> {
    key.strip_prefix(creators(policy_id).as_slice())
}

/// `<policy>/created/<object>`: what a document's first block fixes about
/// its create, its collection and links, written with the block.
pub(super) fn created(policy_id: &str, object: &str) -> Vec<u8> {
    format!("{}{object}", under(policy_id, "created")).into_bytes()
}

/// `<policy>/first/<object>`: a document's first composite block and its
/// signature block, sent with the document's create.
pub(super) fn first_block(policy_id: &str, object: &str) -> Vec<u8> {
    format!("{}{object}", under(policy_id, "first")).into_bytes()
}
