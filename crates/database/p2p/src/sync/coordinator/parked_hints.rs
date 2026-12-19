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

use rapidhash::RapidHashMap;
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
pub(super) struct ParkedHintEntry {
    pub(super) origin: Arc<str>,
    pub(super) hint: Arc<ParkedHeadHint>,
    pub(super) inserted_at: Instant,
    pub(super) bytes: usize,
}

/// What parking one hint did with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ParkOutcome {
    /// The hint is in the table.
    Inserted,
    /// An equivalent head for the same origin is already parked.
    Duplicate,
    /// The hint alone exceeds the whole byte cap and was refused.
    Oversized,
    /// In-flight replay reservations leave no room for this hint.
    AtCapacity,
    /// The hint's original lifetime already elapsed before it could requeue.
    Expired,
}

/// Exclusive right to replay one origin's parked hints.
pub(super) struct ParkedHintReplayClaim {
    hints: ParkedHeadHints,
    origin: String,
}

impl Drop for ParkedHintReplayClaim {
    fn drop(&mut self) {
        self.hints.end_replay(&self.origin);
    }
}

/// One hint taken from the parked table for replay. Its byte and count
/// reservation stays charged until it is dropped or re-parked.
pub(super) struct ParkedReplayEntry {
    entry: Option<Arc<ParkedHintEntry>>,
    hints: ParkedHeadHints,
}

impl ParkedReplayEntry {
    fn new(entry: Arc<ParkedHintEntry>, hints: ParkedHeadHints) -> Self {
        Self {
            entry: Some(entry),
            hints,
        }
    }

    fn entry_ref(&self) -> &Arc<ParkedHintEntry> {
        self.entry
            .as_ref()
            .expect("replay entry still owns its hint")
    }
}

impl std::ops::Deref for ParkedReplayEntry {
    type Target = ParkedHintEntry;

    fn deref(&self) -> &Self::Target {
        self.entry_ref()
    }
}

impl Drop for ParkedReplayEntry {
    fn drop(&mut self) {
        if let Some(entry) = self.entry.take() {
            self.hints.release_in_flight(&entry);
        }
    }
}

#[derive(Debug, Default, Clone)]
struct ParkedHintState {
    entries: VecDeque<Arc<ParkedHintEntry>>,
    /// Hints taken for replay whose budget reservation is still held.
    in_flight: VecDeque<Arc<ParkedHintEntry>>,
    /// Resident bytes of parked and in-flight hints together.
    total_bytes: usize,
}

struct ParkedHeadHintsInner {
    state: Atom<ParkedHintState>,
    replaying: Atom<RapidHashMap<String, ()>>,
    max_per_origin: usize,
    max_total: usize,
    max_bytes: usize,
    ttl: Duration,
    parked_total: AtomicU64,
    replayed_total: AtomicU64,
    evicted_total: AtomicU64,
    oversized_total: AtomicU64,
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
                replaying: Atom::new(RapidHashMap::default()),
                max_per_origin: max_per_origin.max(1),
                max_total: max_total.max(1),
                max_bytes,
                ttl: ttl.max(Duration::from_secs(1)),
                parked_total: AtomicU64::new(0),
                replayed_total: AtomicU64::new(0),
                evicted_total: AtomicU64::new(0),
                oversized_total: AtomicU64::new(0),
            }),
        }
    }

    /// Park `message` for `origin`. A duplicate head already parked for the
    /// same origin is ignored; a full per-origin, total or byte bound evicts
    /// the oldest entry first. A head larger than the whole byte cap is
    /// dropped rather than admitted alone. In-flight replay reservations keep
    /// their share of the total and byte bounds, so a batch being replayed
    /// cannot be displaced by another origin's new hints.
    pub(super) fn park(
        &self,
        origin: String,
        propagation_source: PeerId,
        message: PushLogBroadcast,
        topic: String,
    ) -> ParkOutcome {
        self.park_inner(origin, propagation_source, message, topic, true)
    }

    /// Park a hint that was already counted when first parked, such as a
    /// hint re-parked when its origin disconnected during replay.
    pub(super) fn repark(
        &self,
        origin: String,
        propagation_source: PeerId,
        message: PushLogBroadcast,
        topic: String,
    ) -> ParkOutcome {
        self.park_inner(origin, propagation_source, message, topic, false)
    }

    fn park_inner(
        &self,
        origin: String,
        propagation_source: PeerId,
        mut message: PushLogBroadcast,
        topic: String,
        count_parked: bool,
    ) -> ParkOutcome {
        // The origin signature was verified before parking; the cached
        // unsigned CBOR copy is a second full payload copy no replay needs.
        message.clear_received_origin_signing_bytes();
        let origin: Arc<str> = Arc::from(crate::transport::canonical_peer_id(&origin).into_owned());
        let hint = Arc::new(ParkedHeadHint {
            propagation_source,
            message,
            topic,
        });
        let bytes = hint_bytes(&origin, &hint);
        if bytes > self.inner.max_bytes {
            self.inner.oversized_total.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(
                origin = %origin,
                bytes,
                max_bytes = self.inner.max_bytes,
                "Dropping parked head hint larger than the whole parked-hint byte cap"
            );
            return ParkOutcome::Oversized;
        }
        self.insert_prepared(
            Arc::new(ParkedHintEntry {
                origin,
                hint,
                inserted_at: Instant::now(),
                bytes,
            }),
            count_parked,
            false,
        )
    }

    /// Remove and return every live hint parked for `origin`, oldest first.
    /// Expired entries are discarded and counted as evicted, never replayed.
    #[cfg(test)]
    pub(super) fn take_origin(&self, origin: &str) -> Vec<Arc<ParkedHeadHint>> {
        self.take_origin_entries(origin)
            .into_iter()
            .map(|entry| Arc::clone(&entry.hint))
            .collect()
    }

    /// Remove and return every live entry parked for `origin`, oldest first,
    /// with its original insertion time and byte charge intact. Each returned
    /// hint keeps its count and byte reservation charged until it is dropped
    /// or re-parked, so an in-flight replay batch stays inside the shared
    /// retention budget.
    pub(super) fn take_origin_entries(&self, origin: &str) -> Vec<ParkedReplayEntry> {
        let canonical = crate::transport::canonical_peer_id(origin);
        let origin = canonical.as_ref();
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
            let mut in_flight = current.in_flight.clone();
            let mut total = in_flight
                .iter()
                .fold(0usize, |sum, entry| sum.saturating_add(entry.bytes));
            taken.clear();
            evicted_now = 0;
            for entry in &current.entries {
                if now.duration_since(entry.inserted_at) >= self.inner.ttl {
                    evicted_now += 1;
                    continue;
                }
                if entry.origin.as_ref() == origin {
                    taken.push(Arc::clone(entry));
                    in_flight.push_back(Arc::clone(entry));
                    total = total.saturating_add(entry.bytes);
                    continue;
                }
                total = total.saturating_add(entry.bytes);
                remaining.push_back(Arc::clone(entry));
            }
            ParkedHintState {
                entries: remaining,
                in_flight,
                total_bytes: total,
            }
        });
        if evicted_now > 0 {
            self.inner
                .evicted_total
                .fetch_add(evicted_now, Ordering::Relaxed);
        }
        taken
            .into_iter()
            .map(|entry| ParkedReplayEntry::new(entry, self.clone()))
            .collect()
    }

    /// Put a retained entry back into the table after a retryable replay
    /// failure, keeping its original insertion time and byte charge. It is
    /// dropped if its lifetime elapsed meanwhile.
    pub(super) fn requeue_retained(&self, entry: ParkedReplayEntry) -> ParkOutcome {
        let mut entry = entry;
        let Some(entry) = entry.entry.take() else {
            return ParkOutcome::Expired;
        };
        self.insert_prepared(entry, false, true)
    }

    /// Drop one entry's in-flight budget reservation when replay finishes
    /// with it without re-parking it.
    fn release_in_flight(&self, entry: &Arc<ParkedHintEntry>) {
        self.inner.state.rcu(|current: &ParkedHintState| {
            let mut in_flight = VecDeque::with_capacity(current.in_flight.len());
            let mut removed = false;
            for held in &current.in_flight {
                if !removed && Arc::ptr_eq(held, entry) {
                    removed = true;
                    continue;
                }
                in_flight.push_back(Arc::clone(held));
            }
            if !removed {
                return current.clone();
            }
            ParkedHintState {
                entries: current.entries.clone(),
                in_flight,
                total_bytes: current.total_bytes.saturating_sub(entry.bytes),
            }
        });
    }

    /// Count and release parked hints whose lifetime elapsed, so an idle
    /// node's sync status reflects them without waiting for another park or
    /// take. In-flight replay entries keep their reservation until replay
    /// finishes with them.
    pub(super) fn evict_expired(&self) -> u64 {
        let needs_prune = self.inner.state.peek(|current| {
            current
                .entries
                .iter()
                .any(|entry| Instant::now().duration_since(entry.inserted_at) >= self.inner.ttl)
        });
        if !needs_prune {
            return 0;
        }
        let mut evicted_now = 0u64;
        self.inner.state.rcu(|current: &ParkedHintState| {
            evicted_now = 0;
            let in_flight_bytes = current
                .in_flight
                .iter()
                .fold(0usize, |sum, entry| sum.saturating_add(entry.bytes));
            let mut entries = VecDeque::with_capacity(current.entries.len());
            let mut total = in_flight_bytes;
            for entry in &current.entries {
                if Instant::now().duration_since(entry.inserted_at) >= self.inner.ttl {
                    evicted_now += 1;
                    continue;
                }
                total = total.saturating_add(entry.bytes);
                entries.push_back(Arc::clone(entry));
            }
            if evicted_now == 0 {
                return current.clone();
            }
            ParkedHintState {
                entries,
                in_flight: current.in_flight.clone(),
                total_bytes: total,
            }
        });
        if evicted_now > 0 {
            self.inner
                .evicted_total
                .fetch_add(evicted_now, Ordering::Relaxed);
        }
        evicted_now
    }

    /// Insert a prepared entry, evicting expired and over-cap entries and
    /// preserving its original insertion time and byte charge. An entry
    /// re-parked from replay already holds its budget reservation, so it is
    /// removed from the in-flight accounting while staying charged.
    fn insert_prepared(
        &self,
        entry: Arc<ParkedHintEntry>,
        count_parked: bool,
        from_in_flight: bool,
    ) -> ParkOutcome {
        let mut outcome = ParkOutcome::Duplicate;
        let mut evicted_now = 0u64;
        self.inner.state.rcu(|current: &ParkedHintState| {
            let now = Instant::now();
            evicted_now = 0;
            let mut in_flight = current.in_flight.clone();
            let mut total = current.total_bytes;
            if from_in_flight {
                let mut removed = false;
                let mut held = VecDeque::with_capacity(in_flight.len());
                for existing in &in_flight {
                    if !removed && Arc::ptr_eq(existing, &entry) {
                        removed = true;
                        continue;
                    }
                    held.push_back(Arc::clone(existing));
                }
                if removed {
                    in_flight = held;
                    total = total.saturating_sub(entry.bytes);
                }
            }
            if now.duration_since(entry.inserted_at) >= self.inner.ttl {
                outcome = ParkOutcome::Expired;
                return ParkedHintState {
                    entries: current.entries.clone(),
                    in_flight,
                    total_bytes: total,
                };
            }
            let mut entries: VecDeque<Arc<ParkedHintEntry>> = current.entries.clone();
            let mut evicted = 0u64;
            entries.retain(|old| {
                let fresh = now.duration_since(old.inserted_at) < self.inner.ttl;
                if !fresh {
                    total = total.saturating_sub(old.bytes);
                    evicted += 1;
                }
                fresh
            });
            let duplicate = entries.iter().chain(in_flight.iter()).any(|old| {
                old.origin.as_ref() == entry.origin.as_ref()
                    && old.hint.message.collection_id == entry.hint.message.collection_id
                    && old.hint.message.doc_id == entry.hint.message.doc_id
                    && old.hint.message.cid == entry.hint.message.cid
            });
            if duplicate {
                outcome = ParkOutcome::Duplicate;
                evicted_now = evicted;
                return ParkedHintState {
                    entries,
                    in_flight,
                    total_bytes: total,
                };
            }
            let in_flight_bytes = in_flight
                .iter()
                .fold(0usize, |sum, held| sum.saturating_add(held.bytes));
            let in_flight_for_origin = in_flight
                .iter()
                .filter(|old| old.origin.as_ref() == entry.origin.as_ref())
                .count();
            // An in-flight replay batch cannot be evicted, so when its
            // reservations alone leave no room refuse before touching any
            // parked hint.
            if in_flight_for_origin >= self.inner.max_per_origin
                || in_flight.len() >= self.inner.max_total
                || in_flight_bytes.saturating_add(entry.bytes) > self.inner.max_bytes
            {
                outcome = ParkOutcome::AtCapacity;
                evicted_now = evicted;
                return ParkedHintState {
                    entries,
                    in_flight,
                    total_bytes: total,
                };
            }
            while entries
                .iter()
                .filter(|old| old.origin.as_ref() == entry.origin.as_ref())
                .count()
                + in_flight_for_origin
                >= self.inner.max_per_origin
            {
                let Some(index) = entries
                    .iter()
                    .position(|old| old.origin.as_ref() == entry.origin.as_ref())
                else {
                    break;
                };
                if let Some(removed) = entries.remove(index) {
                    total = total.saturating_sub(removed.bytes);
                    evicted += 1;
                }
            }
            while entries.len() + in_flight.len() >= self.inner.max_total
                || total.saturating_add(entry.bytes) > self.inner.max_bytes
            {
                let Some(removed) = entries.pop_front() else {
                    break;
                };
                total = total.saturating_sub(removed.bytes);
                evicted += 1;
            }
            if entries.len() + in_flight.len() >= self.inner.max_total
                || total.saturating_add(entry.bytes) > self.inner.max_bytes
            {
                outcome = ParkOutcome::AtCapacity;
                evicted_now = evicted;
                return ParkedHintState {
                    entries,
                    in_flight,
                    total_bytes: total,
                };
            }
            entries.push_back(Arc::clone(&entry));
            total = total.saturating_add(entry.bytes);
            outcome = ParkOutcome::Inserted;
            evicted_now = evicted;
            ParkedHintState {
                entries,
                in_flight,
                total_bytes: total,
            }
        });
        if outcome == ParkOutcome::Expired {
            evicted_now = 1;
        }
        if outcome == ParkOutcome::Inserted && count_parked {
            self.inner.parked_total.fetch_add(1, Ordering::Relaxed);
        }
        if evicted_now > 0 {
            self.inner
                .evicted_total
                .fetch_add(evicted_now, Ordering::Relaxed);
        }
        outcome
    }

    /// Claim the exclusive right to replay `origin`'s parked hints. A live
    /// claim already held for `origin` makes this return `None`, so one
    /// origin never runs two replays concurrently.
    pub(super) fn begin_replay(&self, origin: &str) -> Option<ParkedHintReplayClaim> {
        let canonical = crate::transport::canonical_peer_id(origin);
        let origin = canonical.as_ref();
        if self
            .inner
            .replaying
            .peek(|replaying| replaying.contains_key(origin))
        {
            return None;
        }
        let mut claimed = false;
        self.inner.replaying.rcu(|current| {
            let mut next = current.clone();
            claimed = !next.contains_key(origin);
            if claimed {
                next.insert(origin.to_owned(), ());
            }
            next
        });
        claimed.then(|| ParkedHintReplayClaim {
            hints: self.clone(),
            origin: origin.to_owned(),
        })
    }

    fn end_replay(&self, origin: &str) {
        self.inner.replaying.rcu(|current| {
            let mut next = current.clone();
            next.remove(origin);
            next
        });
    }

    /// Whether any entry (live or not-yet-pruned) is parked for `origin`.
    pub(super) fn has_origin(&self, origin: &str) -> bool {
        let canonical = crate::transport::canonical_peer_id(origin);
        let origin = canonical.as_ref();
        self.inner.state.peek(|current| {
            current
                .entries
                .iter()
                .any(|entry| entry.origin.as_ref() == origin)
        })
    }

    pub(super) fn oversized_total(&self) -> u64 {
        self.inner.oversized_total.load(Ordering::Relaxed)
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
    pub(super) fn bytes_len(&self) -> usize {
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
        assert_eq!(hints.oversized_total(), 1);
        assert!(hints.take_origin("origin-a").is_empty());
    }

    #[nuclei::test(start_paused = true)]
    async fn expiry_is_counted_when_a_reader_asks_without_replay_or_parking() {
        let ttl = Duration::from_secs(300);
        let hints = ParkedHeadHints::new(4, 4, 1024 * 1024, ttl);
        park(&hints, "origin-a", "doc-a", 1, 16);
        assert_eq!(hints.evicted_total(), 0);

        nuclei::time::advance(ttl + Duration::from_secs(1)).await;
        assert_eq!(hints.evict_expired(), 1);
        assert_eq!(hints.evicted_total(), 1);
        assert_eq!(hints.bytes_len(), 0);
        assert_eq!(hints.evict_expired(), 0, "an expired hint is counted once");
        assert_eq!(hints.evicted_total(), 1);
    }

    #[test]
    fn replay_batch_stays_charged_against_total_and_byte_caps() {
        let hints = ParkedHeadHints::new(8, 2, 1024 * 1024, Duration::from_secs(300));
        park(&hints, "origin-a", "doc-a", 1, 16);
        park(&hints, "origin-a", "doc-b", 2, 16);
        let in_flight_bytes = hints.bytes_len();
        assert!(in_flight_bytes > 0);

        let taken = hints.take_origin_entries("origin-a");
        assert_eq!(taken.len(), 2);
        assert_eq!(
            hints.bytes_len(),
            in_flight_bytes,
            "a taken replay batch stays charged until it finishes"
        );

        // Both total slots are reserved by the batch: a new origin cannot
        // evict or displace it.
        let outcome = hints.park(
            "origin-b".to_string(),
            PeerId::new("relay-peer".to_string()),
            hint("doc-c", 3, 16),
            "collection1".to_string(),
        );
        assert_eq!(outcome, ParkOutcome::AtCapacity);
        assert!(hints.take_origin("origin-b").is_empty());

        drop(taken.into_iter().next());
        let outcome = hints.park(
            "origin-b".to_string(),
            PeerId::new("relay-peer".to_string()),
            hint("doc-c", 3, 16),
            "collection1".to_string(),
        );
        assert_eq!(outcome, ParkOutcome::Inserted);
        assert_eq!(hints.take_origin("origin-b").len(), 1);
        assert_eq!(hints.bytes_len(), 0);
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
