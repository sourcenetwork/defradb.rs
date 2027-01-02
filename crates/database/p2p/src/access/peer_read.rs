//! The app's say over which documents a peer may receive.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use defra_core::thread_bounds::MaybeSendSync;
use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;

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

/// What one reply knows about the validator: the time its questions took, and
/// their answers. Nothing of it outlives the reply.
#[derive(Clone)]
pub struct ReplyBudget(Arc<Inner>);

struct Inner {
    limit: Duration,
    used_nanos: AtomicU64,
    told: AtomicBool,
    answers: HopscotchMap<Question, bool, RandomState>,
}

/// The stable collection id and the document asked about, none for a
/// collection commit.
type Question = (String, Option<String>);

/// What the budget says before a question is asked.
pub enum Asked {
    /// The reply has this answer already, or its budget is spent: a refusal.
    Answered(bool),
    /// Ask, and wait at most this long.
    Within(Duration),
}

impl ReplyBudget {
    /// A whole reply's budget, from now.
    pub fn start() -> Self {
        Self::with_limit(REPLY_LIMIT)
    }

    /// A budget of `limit` from now.
    pub fn with_limit(limit: Duration) -> Self {
        Self(Arc::new(Inner {
            limit,
            used_nanos: AtomicU64::new(0),
            told: AtomicBool::new(false),
            answers: HopscotchMap::with_hasher(RandomState::default()),
        }))
    }

    /// The remembered answer, a refusal once the budget is spent, or the time
    /// left.
    pub fn ask(&self, peer_id: &str, collection_id: &str, doc_id: Option<&str>) -> Asked {
        let question = (collection_id.to_string(), doc_id.map(str::to_string));
        if let Some(answer) = self.0.answers.get(&question) {
            return Asked::Answered(answer);
        }
        let left = self.left();
        if left.is_zero() {
            // The spend is logged once for the whole reply, not once per refusal.
            if !self.0.told.swap(true, Ordering::AcqRel) {
                tracing::debug!(
                    %peer_id,
                    "peer read: reply budget spent, refusing the rest"
                );
            }
            return Asked::Answered(false);
        }
        Asked::Within(left)
    }

    /// Adds the time a question took and remembers its answer.
    pub fn answered(
        &self,
        collection_id: &str,
        doc_id: Option<&str>,
        took: Duration,
        allowed: bool,
    ) {
        let nanos = u64::try_from(took.as_nanos()).unwrap_or(u64::MAX);
        let _ = self
            .0
            .used_nanos
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                Some(used.saturating_add(nanos))
            });
        self.0.answers.insert(
            (collection_id.to_string(), doc_id.map(str::to_string)),
            allowed,
        );
    }

    /// Whether the validator's time in this reply is used up.
    pub fn is_spent(&self) -> bool {
        self.left().is_zero()
    }

    /// How much of the reply's time the validator may still take.
    fn left(&self) -> Duration {
        let used = Duration::from_nanos(self.0.used_nanos.load(Ordering::Acquire));
        self.0.limit.saturating_sub(used)
    }
}

/// Decides what this node hands a peer, beside every other check it makes.
///
/// One gate answers document sync, block requests and collection history: it
/// may answer a document once per reply, so a second question in the same
/// reply costs nothing. It only narrows: `Refused` stands against what the
/// other checks would serve, and `Allowed` grants nothing they would refuse.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait PeerReadGate: MaybeSendSync {
    /// Whether an installed validator decides anything for `collection_id`.
    /// Nothing is governed when no validator is installed. An id this node
    /// cannot resolve counts as governed, so a block naming it is not served.
    async fn governs(&self, collection_id: &str) -> bool;

    /// Whether `peer_id` may receive `doc_id` of `collection_id`, spending
    /// `budget`: which collection it is, whether the gate governs it, and the
    /// answer for this document. `collection_id` may be a stable collection id
    /// or a collection version id. `doc_id` `None` names a collection commit,
    /// which names no document.
    async fn decide(
        &self,
        peer_id: &str,
        collection_id: &str,
        doc_id: Option<&str>,
        budget: &ReplyBudget,
    ) -> PeerReadVerdict;
}
