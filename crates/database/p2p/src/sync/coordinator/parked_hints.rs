//! Relayed head hints whose authenticated origin is not yet transport-routable.
//!
//! pinc carries collection-topic messages through hubs, so a hint can reach a
//! subscriber from its signed origin before the subscriber dials that peer.
//! The hint is advisory until the origin connects: parking it keeps it from
//! creating a durable obligation bound to an unreachable provider, and replay
//! runs it through the normal gossip path once the origin is routable.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use kovan::Atom;

use crate::message::PushLogBroadcast;
use crate::rt::time::Instant;
use crate::transport::PeerId;

/// One parked hint, with everything needed to replay it through the normal
/// gossip handler.
#[derive(Debug, Clone)]
pub(super) struct ParkedHeadHint {
    pub(super) propagation_source: PeerId,
    pub(super) message: PushLogBroadcast,
    pub(super) topic: String,
}

#[derive(Debug, Clone)]
struct ParkedHintEntry {
    origin: String,
    /// `(collection_id, doc_id, cid bytes)`; one parked hint per head.
    key: (String, String, Vec<u8>),
    hint: ParkedHeadHint,
    inserted_at: Instant,
}

#[derive(Debug, Default, Clone)]
struct ParkedHintState {
    entries: VecDeque<ParkedHintEntry>,
}

/// Bounded per-origin and total table of relayed head hints waiting for their
/// origin to become transport-routable.
pub(crate) struct ParkedHeadHints {
    state: Atom<ParkedHintState>,
    max_per_origin: usize,
    max_total: usize,
    ttl: Duration,
    parked_total: AtomicU64,
    replayed_total: AtomicU64,
    evicted_total: AtomicU64,
}

impl Default for ParkedHeadHints {
    fn default() -> Self {
        Self::new(
            crate::sync::DEFAULT_GOSSIP_HINT_MAX_PER_ORIGIN,
            crate::sync::DEFAULT_GOSSIP_HINT_MAX_TOTAL,
            crate::sync::DEFAULT_GOSSIP_HINT_TTL,
        )
    }
}

impl ParkedHeadHints {
    pub(super) fn new(max_per_origin: usize, max_total: usize, ttl: Duration) -> Self {
        Self {
            state: Atom::new(ParkedHintState::default()),
            max_per_origin: max_per_origin.max(1),
            max_total: max_total.max(1),
            ttl: ttl.max(Duration::from_secs(1)),
            parked_total: AtomicU64::new(0),
            replayed_total: AtomicU64::new(0),
            evicted_total: AtomicU64::new(0),
        }
    }

    /// Park `message` for `origin`. A duplicate head already parked for any
    /// origin is ignored; a full per-origin or total table evicts the oldest
    /// entry first.
    pub(super) fn park(
        &self,
        origin: String,
        propagation_source: PeerId,
        message: PushLogBroadcast,
        topic: String,
    ) {
        let key = (
            message.collection_id.clone(),
            message.doc_id.clone(),
            message.cid.to_vec(),
        );
        let now = Instant::now();
        let mut inserted = false;
        let mut evicted_now = 0;
        self.state.rcu(|current| {
            let mut entries = current.entries.clone();
            let mut evicted = 0u64;
            let before = entries.len();
            entries.retain(|entry| now.duration_since(entry.inserted_at) < self.ttl);
            evicted += (before - entries.len()) as u64;
            inserted = false;
            if entries
                .iter()
                .any(|entry| entry.origin == origin && entry.key == key)
            {
                evicted_now = evicted;
                return ParkedHintState { entries };
            }
            let origin_count = entries
                .iter()
                .filter(|entry| entry.origin == origin)
                .count();
            if origin_count >= self.max_per_origin {
                if let Some(index) = entries.iter().position(|entry| entry.origin == origin) {
                    entries.remove(index);
                    evicted += 1;
                }
            }
            if entries.len() >= self.max_total && entries.pop_front().is_some() {
                evicted += 1;
            }
            entries.push_back(ParkedHintEntry {
                origin: origin.clone(),
                key: key.clone(),
                hint: ParkedHeadHint {
                    propagation_source: propagation_source.clone(),
                    message: message.clone(),
                    topic: topic.clone(),
                },
                inserted_at: now,
            });
            inserted = true;
            evicted_now = evicted;
            ParkedHintState { entries }
        });
        if inserted {
            self.parked_total.fetch_add(1, Ordering::Relaxed);
        }
        if evicted_now > 0 {
            self.evicted_total.fetch_add(evicted_now, Ordering::Relaxed);
        }
    }

    /// Remove and return every hint parked for `origin`, oldest first.
    pub(super) fn take_origin(&self, origin: &str) -> Vec<ParkedHeadHint> {
        let mut taken = Vec::new();
        self.state.rcu(|current| {
            let mut remaining = VecDeque::with_capacity(current.entries.len());
            taken = Vec::new();
            for entry in current.entries.clone() {
                if entry.origin == origin {
                    taken.push(entry.hint);
                } else {
                    remaining.push_back(entry);
                }
            }
            ParkedHintState { entries: remaining }
        });
        taken
    }

    pub(super) fn record_replayed(&self, count: u64) {
        self.replayed_total.fetch_add(count, Ordering::Relaxed);
    }

    pub(super) fn parked_total(&self) -> u64 {
        self.parked_total.load(Ordering::Relaxed)
    }

    pub(super) fn replayed_total(&self) -> u64 {
        self.replayed_total.load(Ordering::Relaxed)
    }

    pub(super) fn evicted_total(&self) -> u64 {
        self.evicted_total.load(Ordering::Relaxed)
    }
}
