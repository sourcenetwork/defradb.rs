//! Counters for P2P sync observability.
//!
//! Increments are cheap atomic operations; snapshots provide a point-in-time
//! view so integration tests can assert bounded retry behavior without
//! scraping noisy logs (see issue #858).
//!
//! Most counters live on the `SyncDiagnostics` struct and are scoped to one
//! `SyncManager`. Gossip decode failures are kept in a process-global static
//! because the pinc gossip path runs in the transport layer and does not
//! have direct access to a `SyncManager`.

use std::{
    collections::VecDeque,
    sync::atomic::{AtomicU64, Ordering},
};

use kovan::Atom;
use regolith::sync::Lazy;

use super::log_throttle::DagFetchLogThrottles;
use super::walk_stats::{MissingLinkWalkSnapshot, MissingLinkWalkStats, WalkEnding};

/// Process-global counter of gossip payload decode failures.
///
/// The pinc gossip path increments this via
/// `record_gossip_decode_failure`. Exposed through every
/// `SyncDiagnostics::snapshot()` so tests see the same number across all
/// managers in the process.
static GOSSIP_DECODE_FAILURES: AtomicU64 = AtomicU64::new(0);
/// A bounded, deduplicated ring of at most `GOSSIP_DECODE_FAILURE_SAMPLE_LIMIT`
/// samples, replaced as a unit on every rare decode failure.
static RECENT_GOSSIP_DECODE_FAILURES: Lazy<Atom<VecDeque<GossipDecodeFailureSample>>> =
    Lazy::new(|| Atom::new(VecDeque::with_capacity(GOSSIP_DECODE_FAILURE_SAMPLE_LIMIT)));

const GOSSIP_DECODE_FAILURE_SAMPLE_LIMIT: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GossipDecodeFailureSample {
    pub peer_id: String,
    pub topic: String,
    pub message_size: usize,
    pub error: String,
    pub payload_fingerprint: String,
    pub payload_shape_hint: String,
    pub occurrences: u64,
}

/// Record a gossip payload decode failure and return the new total count.
///
/// Return value lets callers apply exponential-backoff sampling (warn on
/// 1st/2nd/4th/8th… occurrence, debug otherwise) without maintaining their
/// own atomic.
///
/// Only a transport's gossip path calls this. Downstream consumers read the
/// total via `SyncDiagnostics::snapshot()` rather than synthesizing failures.
pub fn record_gossip_decode_failure() -> u64 {
    GOSSIP_DECODE_FAILURES.fetch_add(1, Ordering::Relaxed) + 1
}

/// Record a gossip payload decode failure and retain a deduplicated sample.
pub fn record_gossip_decode_failure_sample(sample: GossipDecodeFailureSample) -> u64 {
    let total = record_gossip_decode_failure();
    RECENT_GOSSIP_DECODE_FAILURES.rcu(|current| {
        let mut recent = current.clone();
        let matched = recent.iter().position(|existing| {
            existing.peer_id == sample.peer_id
                && existing.topic == sample.topic
                && existing.payload_fingerprint == sample.payload_fingerprint
                && existing.payload_shape_hint == sample.payload_shape_hint
        });
        match matched.and_then(|index| recent.remove(index)) {
            Some(mut existing) => {
                existing.message_size = sample.message_size;
                existing.error = sample.error.clone();
                existing.occurrences += 1;
                recent.push_back(existing);
            }
            None => {
                recent.push_back(GossipDecodeFailureSample {
                    occurrences: 1,
                    ..sample.clone()
                });
                while recent.len() > GOSSIP_DECODE_FAILURE_SAMPLE_LIMIT {
                    recent.pop_front();
                }
            }
        }
        recent
    });

    total
}

#[derive(Debug, Default)]
pub struct SyncDiagnostics {
    car_empty_responses: AtomicU64,
    car_no_blocks_served: AtomicU64,
    car_requested_cids: AtomicU64,
    car_present_cids: AtomicU64,
    car_served_cids: AtomicU64,
    car_filtered_cids: AtomicU64,
    car_served_bytes: AtomicU64,
    car_received_already_held: AtomicU64,
    provider_rotations: AtomicU64,
    provider_demotions: AtomicU64,
    provider_cooldown_skips: AtomicU64,
    missing_link_retries: AtomicU64,
    missing_link_walks: MissingLinkWalkStats,
    pending_dag_resolved: AtomicU64,
    pending_dag_registered: AtomicU64,
    pending_dag_expired: AtomicU64,
    pending_dag_high_water: AtomicU64,
    persisted_pending_dag_high_water: AtomicU64,
    single_flight_suppressed: AtomicU64,
    already_merged_fast_path: AtomicU64,
    pending_dag_capacity_shed: AtomicU64,
    pending_dag_lookup_inconclusive: AtomicU64,
    gossip_heads_deferred: AtomicU64,
    gossip_heads_shed: AtomicU64,
    unsigned_documents_refused: AtomicU64,
    pending_dag_retry_dispatched: AtomicU64,
    pending_dag_retry_suppressed: AtomicU64,
    pending_dag_fetch_deferred_unavailable: AtomicU64,
    pending_dag_fetch_deferred_contention: AtomicU64,
    pending_dag_fetch_deferred_busy: AtomicU64,
    dag_fetch_doc_waits: AtomicU64,
    dag_fetch_doc_claims_full: AtomicU64,
    dag_fetch_doc_completed_cleared: AtomicU64,
    dag_fetch_have_walk_capped: AtomicU64,
    car_busy_responses: AtomicU64,
    provider_busy_rotations: AtomicU64,
    pending_dag_fetch_exhausted: AtomicU64,
    pending_dag_terminal_merged: AtomicU64,
    pending_dag_terminal_quarantined: AtomicU64,
    pending_dag_tie_reorders: AtomicU64,
    doc_sync_continuations_dropped: AtomicU64,
    doc_sync_requests_evicted: AtomicU64,
    receive_gate_refusals: AtomicU64,
    broadcast_announced: AtomicU64,
    broadcast_failed: AtomicU64,
    dag_fetch_logs: DagFetchLogThrottles,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncDiagnosticsSnapshot {
    pub car_empty_responses: u64,
    pub car_no_blocks_served: u64,
    pub car_requested_cids: u64,
    pub car_present_cids: u64,
    pub car_served_cids: u64,
    pub car_filtered_cids: u64,
    /// Block bytes this node served in CAR responses.
    pub car_served_bytes: u64,
    /// Blocks CAR responses brought that this node already held, other than
    /// the root each fetch asked for by name.
    pub car_received_already_held: u64,
    pub provider_rotations: u64,
    pub provider_demotions: u64,
    pub provider_cooldown_skips: u64,
    pub missing_link_retries: u64,
    /// Length, pages and time of local missing-link walks.
    pub missing_link_walks: MissingLinkWalkSnapshot,
    pub pending_dag_resolved: u64,
    pub pending_dag_registered: u64,
    pub pending_dag_expired: u64,
    pub pending_dag_high_water: u64,
    pub persisted_pending_dag_high_water: u64,
    pub single_flight_suppressed: u64,
    pub already_merged_fast_path: u64,
    pub pending_dag_capacity_shed: u64,
    /// Offers deferred because a capacity probe could not decide.
    pub pending_dag_lookup_inconclusive: u64,
    /// Gossip heads refused at the edge and kept as durable-only records (#2489).
    pub gossip_heads_deferred: u64,
    /// Gossip heads refused with the durable store full: counted losses (#2489).
    pub gossip_heads_shed: u64,
    /// Pushed unsigned documents of a collection under a policy, refused as
    /// they arrived on this node in Vera mode.
    pub unsigned_documents_refused: u64,
    pub pending_dag_retry_dispatched: u64,
    pub pending_dag_retry_suppressed: u64,
    pub pending_dag_fetch_deferred_unavailable: u64,
    pub pending_dag_fetch_deferred_contention: u64,
    pub pending_dag_fetch_deferred_busy: u64,
    /// Fetches that waited for another fetch of their document to end.
    pub dag_fetch_doc_waits: u64,
    /// Fetches that ran unguarded because the document claim table was full.
    pub dag_fetch_doc_claims_full: u64,
    /// Times the memory of completed roots per document was full and cleared.
    pub dag_fetch_doc_completed_cleared: u64,
    pub dag_fetch_have_walk_capped: u64,
    pub car_busy_responses: u64,
    pub provider_busy_rotations: u64,
    pub pending_dag_fetch_exhausted: u64,
    pub pending_dag_terminal_merged: u64,
    /// Pending-DAG registrations moved to quarantine after a deterministic
    /// merge rejection (#1128). See `SyncManager::quarantine_pending_dag`.
    pub pending_dag_terminal_quarantined: u64,
    /// Dispatch passes whose due order the tie-break would have changed.
    pub pending_dag_tie_reorders: u64,
    /// DocSync replies dropped because their continuation did not match the
    /// request this node sent, or exceeded its page bound.
    pub doc_sync_continuations_dropped: u64,
    /// Live requests displaced when the bounded pending request table filled.
    pub doc_sync_requests_evicted: u64,
    /// Pushed documents the receive gate refused, each counted once settled:
    /// on arrival, nothing stored; on a fetched CAR, nothing of it imported
    /// and its root discharged.
    pub receive_gate_refusals: u64,
    /// Committed writes' gossip broadcasts that reached their topics, a
    /// topic no peer subscribes to included.
    pub broadcast_announced_total: u64,
    /// Committed writes' gossip broadcasts that failed: the write is stored
    /// but was not announced.
    pub broadcast_failed_total: u64,
    /// Process-global; see `record_gossip_decode_failure`.
    pub gossip_decode_failures: u64,
    /// Process-global recent samples captured by
    /// `record_gossip_decode_failure_sample`.
    pub recent_gossip_decode_failures: Vec<GossipDecodeFailureSample>,
}

impl SyncDiagnostics {
    pub fn snapshot(&self) -> SyncDiagnosticsSnapshot {
        let missing_link_walks = self.missing_link_walks.snapshot();
        SyncDiagnosticsSnapshot {
            car_empty_responses: self.car_empty_responses.load(Ordering::Relaxed),
            car_no_blocks_served: self.car_no_blocks_served.load(Ordering::Relaxed),
            car_requested_cids: self.car_requested_cids.load(Ordering::Relaxed),
            car_present_cids: self.car_present_cids.load(Ordering::Relaxed),
            car_served_cids: self.car_served_cids.load(Ordering::Relaxed),
            car_filtered_cids: self.car_filtered_cids.load(Ordering::Relaxed),
            car_served_bytes: self.car_served_bytes.load(Ordering::Relaxed),
            car_received_already_held: self.car_received_already_held.load(Ordering::Relaxed),
            provider_rotations: self.provider_rotations.load(Ordering::Relaxed),
            provider_demotions: self.provider_demotions.load(Ordering::Relaxed),
            provider_cooldown_skips: self.provider_cooldown_skips.load(Ordering::Relaxed),
            missing_link_retries: self.missing_link_retries.load(Ordering::Relaxed),
            missing_link_walks,
            pending_dag_resolved: self.pending_dag_resolved.load(Ordering::Relaxed),
            pending_dag_registered: self.pending_dag_registered.load(Ordering::Relaxed),
            pending_dag_expired: self.pending_dag_expired.load(Ordering::Relaxed),
            pending_dag_high_water: self.pending_dag_high_water.load(Ordering::Relaxed),
            persisted_pending_dag_high_water: self
                .persisted_pending_dag_high_water
                .load(Ordering::Relaxed),
            single_flight_suppressed: self.single_flight_suppressed.load(Ordering::Relaxed),
            already_merged_fast_path: self.already_merged_fast_path.load(Ordering::Relaxed),
            pending_dag_capacity_shed: self.pending_dag_capacity_shed.load(Ordering::Relaxed),
            pending_dag_lookup_inconclusive: self
                .pending_dag_lookup_inconclusive
                .load(Ordering::Relaxed),
            gossip_heads_deferred: self.gossip_heads_deferred.load(Ordering::Relaxed),
            gossip_heads_shed: self.gossip_heads_shed.load(Ordering::Relaxed),
            unsigned_documents_refused: self.unsigned_documents_refused.load(Ordering::Relaxed),
            pending_dag_retry_dispatched: self.pending_dag_retry_dispatched.load(Ordering::Relaxed),
            pending_dag_retry_suppressed: self.pending_dag_retry_suppressed.load(Ordering::Relaxed),
            pending_dag_fetch_deferred_unavailable: self
                .pending_dag_fetch_deferred_unavailable
                .load(Ordering::Relaxed),
            dag_fetch_doc_waits: self.dag_fetch_doc_waits.load(Ordering::Relaxed),
            dag_fetch_doc_claims_full: self.dag_fetch_doc_claims_full.load(Ordering::Relaxed),
            dag_fetch_doc_completed_cleared: self
                .dag_fetch_doc_completed_cleared
                .load(Ordering::Relaxed),
            dag_fetch_have_walk_capped: self.dag_fetch_have_walk_capped.load(Ordering::Relaxed),
            pending_dag_fetch_deferred_contention: self
                .pending_dag_fetch_deferred_contention
                .load(Ordering::Relaxed),
            pending_dag_fetch_deferred_busy: self
                .pending_dag_fetch_deferred_busy
                .load(Ordering::Relaxed),
            car_busy_responses: self.car_busy_responses.load(Ordering::Relaxed),
            provider_busy_rotations: self.provider_busy_rotations.load(Ordering::Relaxed),
            pending_dag_fetch_exhausted: self.pending_dag_fetch_exhausted.load(Ordering::Relaxed),
            pending_dag_terminal_merged: self.pending_dag_terminal_merged.load(Ordering::Relaxed),
            pending_dag_terminal_quarantined: self
                .pending_dag_terminal_quarantined
                .load(Ordering::Relaxed),
            pending_dag_tie_reorders: self.pending_dag_tie_reorders.load(Ordering::Relaxed),
            doc_sync_continuations_dropped: self
                .doc_sync_continuations_dropped
                .load(Ordering::Relaxed),
            doc_sync_requests_evicted: self.doc_sync_requests_evicted.load(Ordering::Relaxed),
            receive_gate_refusals: self.receive_gate_refusals.load(Ordering::Relaxed),
            broadcast_announced_total: self.broadcast_announced.load(Ordering::Relaxed),
            broadcast_failed_total: self.broadcast_failed.load(Ordering::Relaxed),
            gossip_decode_failures: GOSSIP_DECODE_FAILURES.load(Ordering::Relaxed),
            recent_gossip_decode_failures: RECENT_GOSSIP_DECODE_FAILURES
                .peek(|recent| recent.iter().cloned().collect()),
        }
    }

    pub fn record_car_empty_response(&self) {
        self.car_empty_responses.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_car_no_blocks_served(&self) {
        self.car_no_blocks_served.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_car_serve_counts(
        &self,
        requested: usize,
        present: usize,
        served: usize,
        filtered: usize,
    ) {
        self.car_requested_cids
            .fetch_add(requested as u64, Ordering::Relaxed);
        self.car_present_cids
            .fetch_add(present as u64, Ordering::Relaxed);
        self.car_served_cids
            .fetch_add(served as u64, Ordering::Relaxed);
        self.car_filtered_cids
            .fetch_add(filtered as u64, Ordering::Relaxed);
    }

    pub fn record_car_served_bytes(&self, bytes: usize) {
        self.car_served_bytes
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub fn record_car_received_already_held(&self, blocks: usize) {
        self.car_received_already_held
            .fetch_add(blocks as u64, Ordering::Relaxed);
    }

    pub fn record_provider_rotation(&self) {
        self.provider_rotations.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_provider_ranking(&self, demoted: usize, cooling: usize) {
        self.provider_demotions
            .fetch_add(demoted as u64, Ordering::Relaxed);
        self.provider_cooldown_skips
            .fetch_add(cooling as u64, Ordering::Relaxed);
    }

    pub fn record_missing_link_retry(&self) {
        self.missing_link_retries.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_missing_link_walk_error(&self) {
        self.missing_link_walks.record_error();
    }

    pub(crate) fn record_missing_link_walk(
        &self,
        ending: WalkEnding,
        blocks: u64,
        pages: u64,
        elapsed: std::time::Duration,
    ) {
        self.missing_link_walks
            .record(ending, blocks, pages, elapsed);
    }

    pub fn record_pending_dag_resolved(&self) {
        self.pending_dag_resolved.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pending_dag_registered(&self) {
        self.pending_dag_registered.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pending_dag_expired(&self) {
        self.pending_dag_expired.fetch_add(1, Ordering::Relaxed);
    }

    pub fn observe_pending_dag_depth(&self, current: usize) {
        self.pending_dag_high_water
            .fetch_max(current as u64, Ordering::Relaxed);
    }

    pub fn observe_persisted_pending_dag_depth(&self, current: usize) {
        self.persisted_pending_dag_high_water
            .fetch_max(current as u64, Ordering::Relaxed);
    }

    pub fn record_single_flight_suppressed(&self) {
        self.single_flight_suppressed
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_already_merged_fast_path(&self) {
        self.already_merged_fast_path
            .fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_pending_dag_lookup_inconclusive(&self) {
        self.pending_dag_lookup_inconclusive
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pending_dag_capacity_shed(&self) {
        self.pending_dag_capacity_shed
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_gossip_head_deferred(&self) {
        self.gossip_heads_deferred.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_gossip_head_shed(&self) {
        self.gossip_heads_shed.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_receive_gate_refusal(&self) {
        self.receive_gate_refusals.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_unsigned_document_refused(&self) {
        self.unsigned_documents_refused
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pending_dag_retry_dispatched(&self) {
        self.pending_dag_retry_dispatched
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pending_dag_retry_suppressed(&self) {
        self.pending_dag_retry_suppressed
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_dag_fetch_doc_wait(&self) {
        self.dag_fetch_doc_waits.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_dag_fetch_doc_completed_cleared(&self) {
        self.dag_fetch_doc_completed_cleared
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_dag_fetch_doc_claims_full(&self) {
        self.dag_fetch_doc_claims_full
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_dag_fetch_have_walk_capped(&self) {
        self.dag_fetch_have_walk_capped
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pending_dag_fetch_deferred_unavailable(&self) {
        self.pending_dag_fetch_deferred_unavailable
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pending_dag_fetch_deferred_contention(&self) {
        self.pending_dag_fetch_deferred_contention
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Log-level gates for the DAG fetcher's repeated failure lines.
    pub(crate) fn dag_fetch_logs(&self) -> &DagFetchLogThrottles {
        &self.dag_fetch_logs
    }

    pub fn record_pending_dag_fetch_deferred_busy(&self) {
        self.pending_dag_fetch_deferred_busy
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_car_busy_response(&self) {
        self.car_busy_responses.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_provider_busy_rotation(&self) {
        self.provider_busy_rotations.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pending_dag_fetch_exhausted(&self) {
        self.pending_dag_fetch_exhausted
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pending_dag_terminal_merged(&self) {
        self.pending_dag_terminal_merged
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pending_dag_terminal_quarantined(&self) {
        self.pending_dag_terminal_quarantined
            .fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_pending_dag_tie_reorder(&self) {
        self.pending_dag_tie_reorders
            .fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_doc_sync_request_evicted(&self) {
        self.doc_sync_requests_evicted
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_doc_sync_continuation_dropped(&self) {
        self.doc_sync_continuations_dropped
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Counts one committed write's gossip broadcast as announced or failed.
    pub fn record_broadcast_outcome(&self, failed: bool) {
        let counter = match failed {
            true => &self.broadcast_failed,
            false => &self.broadcast_announced,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_manager_counters_start_at_zero() {
        let diag = SyncDiagnostics::default();
        let snap = diag.snapshot();
        assert_eq!(snap.car_empty_responses, 0);
        assert_eq!(snap.car_no_blocks_served, 0);
        assert_eq!(snap.provider_rotations, 0);
        assert_eq!(snap.provider_demotions, 0);
        assert_eq!(snap.provider_cooldown_skips, 0);
        assert_eq!(snap.missing_link_retries, 0);
        assert_eq!(snap.pending_dag_resolved, 0);
        assert_eq!(snap.pending_dag_registered, 0);
        assert_eq!(snap.pending_dag_expired, 0);
        assert_eq!(snap.pending_dag_high_water, 0);
        assert_eq!(snap.persisted_pending_dag_high_water, 0);
        assert_eq!(snap.single_flight_suppressed, 0);
        assert_eq!(snap.already_merged_fast_path, 0);
        assert_eq!(snap.pending_dag_capacity_shed, 0);
        assert_eq!(snap.pending_dag_retry_dispatched, 0);
        assert_eq!(snap.pending_dag_retry_suppressed, 0);
        assert_eq!(snap.pending_dag_fetch_deferred_unavailable, 0);
        assert_eq!(snap.dag_fetch_doc_waits, 0);
        assert_eq!(snap.dag_fetch_doc_claims_full, 0);
        assert_eq!(snap.dag_fetch_doc_completed_cleared, 0);
        assert_eq!(snap.dag_fetch_have_walk_capped, 0);
        assert_eq!(snap.pending_dag_fetch_deferred_contention, 0);
        assert_eq!(snap.pending_dag_fetch_exhausted, 0);
        assert_eq!(snap.pending_dag_terminal_merged, 0);
        assert_eq!(snap.pending_dag_terminal_quarantined, 0);
        assert_eq!(snap.doc_sync_continuations_dropped, 0);
    }

    #[test]
    fn each_per_manager_record_increments_its_counter() {
        let diag = SyncDiagnostics::default();
        diag.record_car_empty_response();
        diag.record_car_empty_response();
        diag.record_car_no_blocks_served();
        diag.record_provider_rotation();
        diag.record_provider_ranking(2, 1);
        diag.record_missing_link_retry();
        diag.record_pending_dag_resolved();
        diag.record_pending_dag_registered();
        diag.record_pending_dag_expired();
        diag.observe_pending_dag_depth(2);
        diag.observe_pending_dag_depth(1);
        diag.observe_persisted_pending_dag_depth(3);
        diag.record_single_flight_suppressed();
        diag.record_already_merged_fast_path();
        diag.record_pending_dag_capacity_shed();
        diag.record_pending_dag_retry_dispatched();
        diag.record_pending_dag_retry_suppressed();
        diag.record_pending_dag_fetch_deferred_unavailable();
        diag.record_dag_fetch_doc_wait();
        diag.record_dag_fetch_doc_claims_full();
        diag.record_dag_fetch_doc_completed_cleared();
        diag.record_dag_fetch_have_walk_capped();
        diag.record_pending_dag_fetch_deferred_contention();
        diag.record_pending_dag_fetch_exhausted();
        diag.record_pending_dag_terminal_merged();
        diag.record_pending_dag_terminal_quarantined();
        diag.record_doc_sync_continuation_dropped();

        let snap = diag.snapshot();
        assert_eq!(snap.car_empty_responses, 2);
        assert_eq!(snap.car_no_blocks_served, 1);
        assert_eq!(snap.provider_rotations, 1);
        assert_eq!(snap.provider_demotions, 2);
        assert_eq!(snap.provider_cooldown_skips, 1);
        assert_eq!(snap.missing_link_retries, 1);
        assert_eq!(snap.pending_dag_resolved, 1);
        assert_eq!(snap.pending_dag_registered, 1);
        assert_eq!(snap.pending_dag_expired, 1);
        assert_eq!(snap.pending_dag_high_water, 2);
        assert_eq!(snap.persisted_pending_dag_high_water, 3);
        assert_eq!(snap.single_flight_suppressed, 1);
        assert_eq!(snap.already_merged_fast_path, 1);
        assert_eq!(snap.pending_dag_capacity_shed, 1);
        assert_eq!(snap.pending_dag_retry_dispatched, 1);
        assert_eq!(snap.pending_dag_retry_suppressed, 1);
        assert_eq!(snap.pending_dag_fetch_deferred_unavailable, 1);
        assert_eq!(snap.dag_fetch_doc_waits, 1);
        assert_eq!(snap.dag_fetch_doc_claims_full, 1);
        assert_eq!(snap.dag_fetch_doc_completed_cleared, 1);
        assert_eq!(snap.dag_fetch_have_walk_capped, 1);
        assert_eq!(snap.pending_dag_fetch_deferred_contention, 1);
        assert_eq!(snap.pending_dag_fetch_exhausted, 1);
        assert_eq!(snap.pending_dag_terminal_merged, 1);
        assert_eq!(snap.pending_dag_terminal_quarantined, 1);
        assert_eq!(snap.doc_sync_continuations_dropped, 1);
    }

    #[test]
    fn provider_rotations_are_manager_local() {
        let first = SyncDiagnostics::default();
        let second = SyncDiagnostics::default();
        first.record_provider_rotation();

        assert_eq!(first.snapshot().provider_rotations, 1);
        assert_eq!(second.snapshot().provider_rotations, 0);
    }

    #[test]
    fn record_gossip_decode_failure_returns_monotonic_total() {
        // Global counter may already be non-zero from other tests in the
        // process — only assert monotonicity.
        let first = record_gossip_decode_failure();
        let second = record_gossip_decode_failure();
        assert_eq!(second, first + 1);
        assert!(SyncDiagnostics::default().snapshot().gossip_decode_failures >= second);
    }

    #[test]
    fn record_gossip_decode_failure_sample_surfaces_recent_metadata() {
        let topic = format!("topic-{}", uuid::Uuid::new_v4());
        let prefix = format!("deadbeef-{}", uuid::Uuid::new_v4());
        let sample = GossipDecodeFailureSample {
            peer_id: "peer-123".to_string(),
            topic: topic.clone(),
            message_size: 128,
            error: "Hit the end of buffer".to_string(),
            payload_fingerprint: prefix.clone(),
            payload_shape_hint: "cbor_map(keys=[Unexpected])".to_string(),
            occurrences: 0,
        };

        let total = record_gossip_decode_failure_sample(sample);
        let snapshot = SyncDiagnostics::default().snapshot();
        assert!(snapshot.gossip_decode_failures >= total);
        assert!(snapshot.recent_gossip_decode_failures.iter().any(|entry| {
            entry.topic == topic && entry.payload_fingerprint == prefix && entry.occurrences >= 1
        }));
    }

    #[test]
    fn concurrent_increments_are_not_lost() {
        use std::sync::Arc;
        use std::thread;

        let diag = Arc::new(SyncDiagnostics::default());
        let mut handles = Vec::new();
        for _ in 0..8 {
            let d = Arc::clone(&diag);
            handles.push(thread::spawn(move || {
                for _ in 0..1000 {
                    d.record_car_empty_response();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(diag.snapshot().car_empty_responses, 8_000);
    }
}
