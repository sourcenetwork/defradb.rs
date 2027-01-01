//! The app's say over which documents a peer may receive.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use defra_core::thread_bounds::MaybeSendSync;

use crate::rt::time::Instant;

/// The time one reply may spend on the gate's questions. The asking peer
/// gives up after 30 s.
pub const REPLY_LIMIT: Duration = Duration::from_secs(20);

/// What a [`PeerReadGate`] answered about one document for one peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerReadVerdict {
    /// The gate does not decide for this collection: the answer is the same
    /// as without a validator; the node still looks up the collection.
    Ungoverned,
    /// Serve what the node's other checks allow.
    Allowed,
    /// Do not serve.
    Refused,
}

/// The time one reply may spend on the gate's questions, made when the
/// request handler starts.
#[derive(Clone)]
pub struct ReplyBudget {
    until: Instant,
    over: Arc<AtomicBool>,
}

impl ReplyBudget {
    /// A whole reply's budget, from now.
    pub fn start() -> Self {
        Self::with_limit(REPLY_LIMIT)
    }

    /// A budget of `limit` from now.
    pub fn with_limit(limit: Duration) -> Self {
        Self {
            until: Instant::now() + limit,
            over: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The time left, or `None` once the budget is spent or used up.
    pub fn left(&self) -> Option<Duration> {
        if self.over.load(Ordering::Acquire) {
            return None;
        }
        let now = Instant::now();
        (now < self.until).then(|| self.until - now)
    }

    /// Whether the budget is spent, logging that once for the whole reply.
    pub fn spent(&self, peer_id: &str) -> bool {
        if self.left().is_some() {
            return false;
        }
        self.exhausted(peer_id);
        true
    }

    /// Ends the reply's questions, logging that once for the whole reply.
    pub fn exhausted(&self, peer_id: &str) {
        if !self.over.swap(true, Ordering::AcqRel) {
            tracing::debug!(
                %peer_id,
                "peer read: reply budget spent, refusing the rest"
            );
        }
    }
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
    /// `limit` is the time left in the reply's budget.
    async fn governs(&self, collection_id: &str, limit: Duration) -> bool;

    /// Whether `peer_id` may receive `doc_id` of `collection_id`, in one
    /// question: which collection it is, whether the gate governs it, and the
    /// answer for this document. `collection_id` may be a stable collection id
    /// or a collection version id. `doc_id` `None` names a collection commit,
    /// which names no document. `limit` is the time left in the reply's
    /// budget; the gate waits at most its own limit as well.
    async fn decide(
        &self,
        peer_id: &str,
        collection_id: &str,
        doc_id: Option<&str>,
        limit: Duration,
    ) -> PeerReadVerdict;
}
