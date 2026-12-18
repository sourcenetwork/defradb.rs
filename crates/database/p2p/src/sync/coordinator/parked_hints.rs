//! Relayed head hints whose authenticated origin is not yet transport-routable.
//!
//! pinc carries collection-topic messages through hubs, so a hint can reach a
//! subscriber from its signed origin before the subscriber dials that peer.
//! The hint is advisory until the origin connects: parking it keeps it from
//! creating a durable obligation bound to an unreachable provider, and replay
//! runs it through the normal gossip path once the origin is routable.
//!
//! The table is bounded by per-origin count, total count, total resident
//! bytes and age. Every peer-supplied field is accounted by bytes, and entries
//! are immutable shared values so an RCU snapshot clones only pointers.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use regolith::sync::Atom;

use crate::message::PushLogBroadcast;
use crate::rt::time::Instant;
use crate::transport::PeerId;

/// Fixed per-entry bookkeeping charged against the byte cap.
const PARKED_HINT_ENTRY_OVERHEAD: usize = 128;

/// One parked hint, with everything needed to replay it through the normal
/// gossip handler.
#[derive(Debug)]
pub(super) struct ParkedHeadHint {
    pub(super) propagation_source: PeerId,
    pub(super) message: PushLogBroadcast,
    pub(super) topic: String,
}

#[derive(Debug)]
struct ParkedHintEntry {
    origin: Arc<str>,
    hint: Arc<ParkedHeadHint>,
    inserted_at: Instant,
    bytes: usize,
}

#[derive(Debug, Default, Clone)]
struct ParkedHintState {
    entries: VecDeque<Arc<ParkedHintEntry>>,
    total_bytes: usize,
}

struct ParkedHeadHintsInner {
    state: Atom<ParkedHintState>,
    max_per_origin: usize,
    max_total: usize,
    max_bytes: usize,
    ttl: Duration,
    parked_total: AtomicU64,
    replayed_total: AtomicU64,
    evicted_total: AtomicU64,
}

/// Bounded per-origin and total table of relayed head hints waiting for their
/// origin to become transport-routable.
///
/// Cloning shares the table and its counters, so a background replay task and
/// the transport task observe one set of parked hints.
#[derive(Clone)]
pub(crate) struct ParkedHeadHints {
    inner: Arc<ParkedHeadHintsInner>,
}

impl Default for ParkedHeadHints {
    fn default() -> Self {
        Self::new(
            crate::sync::DEFAULT_GOSSIP_HINT_MAX_PER_ORIGIN,
            crate::sync::DEFAULT_GOSSIP_HINT_MAX_TOTAL,
            crate::sync::DEFAULT_GOSSIP_HINT_MAX_BYTES,
            crate::sync::DEFAULT_GOSSIP_HINT_TTL,
        )
    }
}

impl ParkedHeadHints {
    pub(super) fn new(
        max_per_origin: usize,
        max_total: usize,
        max_bytes: usize,
        ttl: Duration,
    ) -> Self {
        Self {
            inner: Arc::new(ParkedHeadHintsInner {
                state: Atom::new(ParkedHintState::default()),
                max_per_origin: max_per_origin.max(1),
                max_total: max_total.max(1),
                max_bytes,
                ttl: ttl.max(Duration::from_secs(1)),
                parked_total: AtomicU64::new(0),
                replayed_total: AtomicU64::new(0),
                evicted_total: AtomicU64::new(0),
            }),
        }
    }

    /// Park `message` for `origin`. A duplicate head already parked for the
    /// same origin is ignored; a full per-origin, total or byte bound evicts
    /// the oldest entry first. A head larger than the whole byte cap is
    /// dropped rather than admitted alone.
    pub(super) fn park(
        &self,
        origin: String,
        propagation_source: PeerId,
        message: PushLogBroadcast,
        topic: String,
    ) {
        self.park_inner(origin, propagation_source, message, topic, true);
    }

    /// Park a hint that was already counted when first parked, such as a
    /// hint re-parked when its origin disconnected during replay.
    pub(super) fn repark(
        &self,
        origin: String,
        propagation_source: PeerId,
        message: PushLogBroadcast,
        topic: String,
    ) {
        self.park_inner(origin, propagation_source, message, topic, false);
    }

    fn park_inner(
        &self,
        origin: String,
        propagation_source: PeerId,
        mut message: PushLogBroadcast,
        topic: String,
        count_parked: bool,
    ) {
        // The origin signature was verified before parking; the cached
        // unsigned CBOR copy is a second full payload copy no replay needs.
        message.clear_received_origin_signing_bytes();
        let origin: Arc<str> = Arc::from(origin);
        let hint = Arc::new(ParkedHeadHint {
            propagation_source,
            message,
            topic,
        });
        let bytes = hint_bytes(&origin, &hint);
        if bytes > self.inner.max_bytes {
            tracing::debug!(
                origin = %origin,
                bytes,
                max_bytes = self.inner.max_bytes,
                "Dropping parked head hint larger than the whole parked-hint byte cap"
            );
            return;
        }
        let mut inserted = false;
        let mut evicted_now = 0u64;
        self.inner.state.rcu(|current: &ParkedHintState| {
            let now = Instant::now();
            let mut entries: VecDeque<Arc<ParkedHintEntry>> = current.entries.clone();
            let mut total = current.total_bytes;
            let mut evicted = 0u64;
            entries.retain(|entry| {
                let fresh = now.duration_since(entry.inserted_at) < self.inner.ttl;
                if !fresh {
                    total = total.saturating_sub(entry.bytes);
                    evicted += 1;
                }
                fresh
            });
            inserted = false;
            let duplicate = entries.iter().any(|entry| {
                entry.origin.as_ref() == origin.as_ref()
                    && entry.hint.message.collection_id == hint.message.collection_id
                    && entry.hint.message.doc_id == hint.message.doc_id
                    && entry.hint.message.cid == hint.message.cid
            });
            if duplicate {
                evicted_now = evicted;
                return ParkedHintState {
                    entries,
                    total_bytes: total,
                };
            }
            while entries
                .iter()
                .filter(|entry| entry.origin.as_ref() == origin.as_ref())
                .count()
                >= self.inner.max_per_origin
            {
                let Some(index) = entries
                    .iter()
                    .position(|entry| entry.origin.as_ref() == origin.as_ref())
                else {
                    break;
                };
                if let Some(removed) = entries.remove(index) {
                    total = total.saturating_sub(removed.bytes);
                    evicted += 1;
                }
            }
            while entries.len() >= self.inner.max_total
                || total.saturating_add(bytes) > self.inner.max_bytes
            {
                let Some(removed) = entries.pop_front() else {
                    break;
                };
                total = total.saturating_sub(removed.bytes);
                evicted += 1;
            }
            entries.push_back(Arc::new(ParkedHintEntry {
                origin: Arc::clone(&origin),
                hint: Arc::clone(&hint),
                inserted_at: now,
                bytes,
            }));
            total = total.saturating_add(bytes);
            inserted = true;
            evicted_now = evicted;
            ParkedHintState {
                entries,
                total_bytes: total,
            }
        });
        if inserted && count_parked {
            self.inner.parked_total.fetch_add(1, Ordering::Relaxed);
        }
        if evicted_now > 0 {
            self.inner
                .evicted_total
                .fetch_add(evicted_now, Ordering::Relaxed);
        }
    }

    /// Remove and return every live hint parked for `origin`, oldest first.
    /// Expired entries are discarded and counted as evicted, never replayed.
    pub(super) fn take_origin(&self, origin: &str) -> Vec<Arc<ParkedHeadHint>> {
        // Read-only fast path: most peer connects have no parked hints and no
        // expired entries, so they never clone a snapshot.
        let needs_prune = self.inner.state.peek(|current| {
            let now = Instant::now();
            current.entries.iter().any(|entry| {
                entry.origin.as_ref() == origin
                    || now.duration_since(entry.inserted_at) >= self.inner.ttl
            })
        });
        if !needs_prune {
            return Vec::new();
        }
        let mut taken = Vec::new();
        let mut evicted_now = 0u64;
        self.inner.state.rcu(|current: &ParkedHintState| {
            let now = Instant::now();
            let mut remaining = VecDeque::with_capacity(current.entries.len());
            let mut total = 0usize;
            taken.clear();
            evicted_now = 0;
            for entry in &current.entries {
                if now.duration_since(entry.inserted_at) >= self.inner.ttl {
                    evicted_now += 1;
                    continue;
                }
                if entry.origin.as_ref() == origin {
                    taken.push(Arc::clone(&entry.hint));
                    continue;
                }
                total = total.saturating_add(entry.bytes);
                remaining.push_back(Arc::clone(entry));
            }
            ParkedHintState {
                entries: remaining,
                total_bytes: total,
            }
        });
        if evicted_now > 0 {
            self.inner
                .evicted_total
                .fetch_add(evicted_now, Ordering::Relaxed);
        }
        taken
    }

    pub(super) fn record_replayed(&self, count: u64) {
        self.inner
            .replayed_total
            .fetch_add(count, Ordering::Relaxed);
    }

    pub(super) fn parked_total(&self) -> u64 {
        self.inner.parked_total.load(Ordering::Relaxed)
    }

    pub(super) fn replayed_total(&self) -> u64 {
        self.inner.replayed_total.load(Ordering::Relaxed)
    }

    pub(super) fn evicted_total(&self) -> u64 {
        self.inner.evicted_total.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    fn bytes_len(&self) -> usize {
        self.inner.state.peek(|current| current.total_bytes)
    }
}

fn hint_bytes(origin: &str, hint: &ParkedHeadHint) -> usize {
    let message = &hint.message;
    let mut bytes = PARKED_HINT_ENTRY_OVERHEAD;
    let fields = [
        origin.len(),
        hint.topic.len(),
        hint.propagation_source.as_str().len(),
        message.doc_id.len(),
        message.collection_id.len(),
        message.creator.len(),
        message.cid.len(),
        message.block.len(),
        message.source_peer_id.as_deref().map_or(0, str::len),
        message.source_public_key.as_ref().map_or(0, Vec::len),
        message.origin_signature.as_ref().map_or(0, Vec::len),
        message.authenticated_source_peer_id().map_or(0, str::len),
        message.authenticated_origin_peer_id().map_or(0, str::len),
    ];
    for field in fields {
        bytes = bytes.saturating_add(field);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use cid::Cid;
    use std::time::Duration;

    use super::*;

    fn hint(doc: &str, cid_byte: u8, block_len: usize) -> PushLogBroadcast {
        let cid = Cid::new_v1(
            0x55,
            cid::multihash::Multihash::<64>::wrap(0x12, &[cid_byte; 32]).unwrap(),
        );
        PushLogBroadcast::new(
            doc.to_string(),
            Bytes::from(cid.to_bytes()),
            "collection1".to_string(),
            "creator1".to_string(),
            Bytes::from(vec![cid_byte; block_len]),
        )
    }

    fn park(
        hints: &ParkedHeadHints,
        origin: &str,
        doc: &str,
        cid_byte: u8,
        block_len: usize,
    ) -> u64 {
        hints.park(
            origin.to_string(),
            PeerId::new("relay-peer".to_string()),
            hint(doc, cid_byte, block_len),
            "collection1".to_string(),
        );
        hints.parked_total()
    }

    #[nuclei::test(start_paused = true)]
    async fn expired_hints_are_evicted_not_replayed() {
        let ttl = Duration::from_secs(300);
        let hints = ParkedHeadHints::new(4, 4, 1024 * 1024, ttl);
        park(&hints, "origin-a", "doc-a", 1, 16);
        assert_eq!(hints.parked_total(), 1);
        assert_eq!(hints.evicted_total(), 0);

        nuclei::time::advance(ttl + Duration::from_secs(1)).await;
        let taken = hints.take_origin("origin-a");
        assert!(taken.is_empty(), "an expired hint must not be replayed");
        assert_eq!(hints.replayed_total(), 0);
        assert_eq!(hints.evicted_total(), 1);
        assert_eq!(hints.bytes_len(), 0);
    }

    #[test]
    fn byte_cap_evicts_the_oldest_hint_and_keeps_accounting() {
        let first = hint("doc-a", 1, 128);
        let second = hint("doc-b", 2, 128);
        let bytes = hint_bytes(
            "origin-a",
            &ParkedHeadHint {
                propagation_source: PeerId::new("relay-peer".to_string()),
                message: first,
                topic: "collection1".to_string(),
            },
        );
        let second_bytes = hint_bytes(
            "origin-a",
            &ParkedHeadHint {
                propagation_source: PeerId::new("relay-peer".to_string()),
                message: second,
                topic: "collection1".to_string(),
            },
        );
        assert_eq!(bytes, second_bytes);
        let hints = ParkedHeadHints::new(8, 8, bytes * 2, Duration::from_secs(300));
        park(&hints, "origin-a", "doc-a", 1, 128);
        park(&hints, "origin-a", "doc-b", 2, 128);
        assert_eq!(hints.bytes_len(), bytes * 2);
        assert_eq!(hints.evicted_total(), 0);
        park(&hints, "origin-a", "doc-c", 3, 128);
        assert_eq!(hints.parked_total(), 3);
        assert_eq!(hints.evicted_total(), 1);
        assert_eq!(hints.bytes_len(), bytes * 2);

        let docs: Vec<_> = hints
            .take_origin("origin-a")
            .into_iter()
            .map(|hint| hint.message.doc_id.clone())
            .collect();
        assert_eq!(docs, vec!["doc-b", "doc-c"]);
    }

    #[test]
    fn oversized_hint_is_not_parked() {
        let hints = ParkedHeadHints::new(8, 8, 1, Duration::from_secs(300));
        park(&hints, "origin-a", "doc-a", 1, 128);
        assert_eq!(hints.parked_total(), 0);
        assert_eq!(hints.evicted_total(), 0);
        assert!(hints.take_origin("origin-a").is_empty());
    }

    #[test]
    fn take_origin_leaves_other_origins_and_prunes_only_its_live_hints() {
        let hints = ParkedHeadHints::new(8, 8, 1024 * 1024, Duration::from_secs(300));
        park(&hints, "origin-a", "doc-a", 1, 16);
        park(&hints, "origin-b", "doc-b", 2, 16);
        let taken = hints.take_origin("origin-a");
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].message.doc_id, "doc-a");
        assert!(hints.take_origin("origin-a").is_empty());
        let remaining = hints.take_origin("origin-b");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].message.doc_id, "doc-b");
    }
}
