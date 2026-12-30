//! The app's say over which documents a peer may receive.

use async_trait::async_trait;
use defra_core::thread_bounds::MaybeSendSync;

/// What a [`PeerReadGate`] answered about one document for one peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerReadVerdict {
    /// The gate does not decide for this collection: serve as if it were
    /// absent, at no extra cost.
    Ungoverned,
    /// Serve what the node's other checks allow.
    Allowed,
    /// Do not serve.
    Refused,
}

/// Decides what this node hands a peer, beside every other check it makes.
///
/// One gate answers document sync, block requests and collection history: it
/// is asked for each answer and nothing it decides is kept, so a peer that
/// loses access gets nothing from the next answer on. It only narrows:
/// `Refused` stands against what the other checks would serve, and `Allowed`
/// grants nothing they would refuse.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait PeerReadGate: MaybeSendSync {
    /// Whether an installed validator decides anything for `collection_id`.
    /// Nothing is governed when no validator is installed. An id this node
    /// cannot resolve counts as governed, so a block naming it is not served.
    async fn governs(&self, collection_id: &str) -> bool;

    /// Whether `peer_id` may receive `doc_id` of `collection_id`, in one
    /// question: which collection it is, whether the gate governs it, and the
    /// answer for this document. `collection_id` may be a stable collection id
    /// or a collection version id. `doc_id` `None` names a collection commit,
    /// which names no document.
    async fn decide(
        &self,
        peer_id: &str,
        collection_id: &str,
        doc_id: Option<&str>,
    ) -> PeerReadVerdict;
}
