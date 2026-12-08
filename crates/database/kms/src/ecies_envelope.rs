//! Context for the hybrid ECIES envelopes in peer key replies.

/// Bind a wrapped key block to the requested CID and the responder's peer id.
pub(crate) fn hybrid_context(cid: &cid::Cid, peer_id: &str) -> Vec<u8> {
    let mut context = cid.to_bytes();
    context.extend_from_slice(peer_id.as_bytes());
    context
}
