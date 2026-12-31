//! Sync coordinator for DefraDB P2P synchronization.
//!
//! The coordinator ties together:
//! - P2P transport for network communication
//! - SyncManager for block storage and merge tracking
//! - Broadcaster for publishing updates
//!
//! # Architecture
//!
//! ```text
//! Database Layer
//!       ↓
//! SyncCoordinator
//!       ├── Broadcaster (publish updates)
//!       ├── SyncManager (store blocks, emit events)
//!       └── Event loop (receive TransportEvents)
//!       ↓
//! DynTransport (network)
//! ```
//!
//! # Security Model: Go-Compatible Ingress + Merge-Time ACP
//!
//! Rust follows the Go DefraDB mental model:
//!
//! - **Replicator registration** expresses outbound replay intent and explicit
//!   replay trust. It controls what we push and which peers are treated as
//!   explicit replicators.
//! - **Direct replicator PushLog acceptance** follows Go's replicator comm
//!   channel and skips receiver-side collection access before merge.
//! - **Pubsub PushLog acceptance** requires collection replicator membership,
//!   a local collection subscription, or explicit replay authorization.
//! - **Inbound Gossip acceptance** treats a local collection subscription as
//!   receive intent, regardless of outbound replicator configuration. Without
//!   a subscription, outbound targets remain invalid gossip sources.
//! - **Document-level ACP** remains the authoritative policy boundary for whether
//!   replicated document content is actually mergeable/readable locally.
//!
//! Pull-sync protocols that mirror Go's `doc-sync` / `sync-branchable` RPCs
//! may be served to connected peers. Document-level ACP remains the
//! authoritative policy boundary for whether replicated document content is
//! mergeable/readable locally.

mod access;
mod accessors;
mod authorizer;
mod broadcast;
mod broadcast_room;
mod closure_depth;
mod constructor;
pub(crate) mod dag_context;
pub(crate) mod dag_fetcher;
pub(crate) mod dag_retry;
mod doc_claim;
mod event_handler;
mod failure_gate;
pub use failure_gate::BROADCAST_FAILURE_SUMMARY_WINDOW;
mod fetch_failures;
mod fetch_logs;
mod fetch_slots;
pub(crate) mod haves;
mod merge_state;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod network_tests;
pub(crate) mod parked_hints;
mod peer_details;
pub(crate) mod provider_health;
mod push_worker;
mod receive_gate;
mod replicators;
mod result_types;
mod rooted_request;
mod selective_car_access;
mod subscriptions;

pub use fetch_slots::{PendingDagFetchSlot, PendingDagFetchSlots};
pub use peer_details::{PeerDetails, PendingFetch, QuarantinedRoot};
pub use result_types::{CreateReplicatorResult, LoadReplicatorsResult};
pub use selective_car_access::{HeadHintCarAuthority, HeadHintCarGrant};

use rapidhash::{HashMapExt, RapidHashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::rt::Notify;
use crate::rt::{mpsc, oneshot};
use acp::DocumentACP;
use cid::Cid;
use defra_core::thread_bounds::{MaybeBoxFuture, MaybeSend};
use futures::future::Shared;
use futures::FutureExt;
use kovan::{Atom, AtomOption};
use kovan_map::HopscotchMap;
use kovan_queue::seg_queue::SegQueue;
use regolith::sync::{Event, OwnedSemaphorePermit, Semaphore};

use crate::access::{AccessMode, ReplicatorRegistry};
use crate::replicator::ReplicationFilterMatcher;
use crate::tracked_task::{TrackedAbort, TrackedTask};
use crate::transport::{DynTransport, P2PTransport, PeerId};
use edge::EdgeError;

use super::broadcaster::Broadcaster;
use super::head_provider::DocumentHeadProvider;
use super::manager::{DagFetchPeerPermit, PendingDag, SyncManager};
use super::peer_state::PeerStateTracker;
use super::rate_limiter::PeerRateLimiter;

#[cfg(test)]
pub(crate) use super::manager::{
    DEFAULT_MAX_CONCURRENT_DAG_FETCHES, DEFAULT_MAX_CONCURRENT_PUSH_TASKS,
    DEFAULT_MAX_DOC_SYNC_REQUEST_DOC_IDS,
};

/// Where a coordinator's push failures arrive
/// ([`SyncCoordinator::attach_failure_channel`]).
pub type PushFailureReceiver = mpsc::Receiver<PushFailure>;

/// A durable retry update emitted by outbound PushLog admission/workers.
///
/// The runtime consumes observations to register scope markers before send,
/// failures to retain/reschedule them, and current acknowledgements to clear them.
#[derive(Debug)]
pub struct PushFailure {
    pub peer_id: String,
    pub doc_id: String,
    pub collection_id: String,
    pub cid: String,
    pub head_priority: u64,
    /// False for a pre-send observation; true for a terminal failure that keeps
    /// the already-registered scope marker on its durable ladder.
    pub create_retry: bool,
    /// This failure is an initial SE-artifact obligation without a PushJob or
    /// previously admitted marker generation. Terminal PushJob failures must
    /// carry their source generation instead.
    pub initial_registration: bool,
    /// Negotiated receiver backpressure, handed to the durable retry owner.
    pub retry_after: Option<Duration>,
    /// Query the durable peer deadline immediately before a transport send.
    pub admission_only: bool,
    /// Successful acknowledgement for this exact scope/head.
    pub acknowledged: bool,
    /// Durable generation installed before this push was admitted.
    pub marker_generation: Option<u64>,
    /// Register-before-send handshake with the durable recorder.
    pub durable_tx: Option<oneshot::Sender<Option<u64>>>,
}

/// Stable diagnostic snapshot of P2P-owned sync resources (#1099).
///
/// Exposed over the P2P operations surface so downstream runtimes can
/// conformance-test and alert on the effective (not just configured) state:
/// live queue occupancy, per-peer backlog, worker slots, pending-DAG depth,
/// retained task handles, and overload counters.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SyncStatus {
    /// Live queue occupancy and retry/retirement counters.
    pub push_backlog: crate::sync::push_backlog::PushBacklogSnapshot,
    /// Lane depth, run sizes and failed runs of the push failure recorder.
    pub failure_recorder: crate::sync::FailureRecorderSnapshot,
    /// Gossip updates folded into a newer update during the short window.
    pub broadcast_coalesced_total: u64,
    /// Duplicate replicator updates folded by the bounded outgoing queue.
    pub push_updates_coalesced_total: u64,
    /// Gossip messages rejected because an unsubscribed sender was configured
    /// only as an outbound replicator target.
    pub gossip_direction_filtered_total: u64,
    /// Document-topic gossip messages dropped because the document is no
    /// longer followed.
    pub gossip_unfollowed_dropped_total: u64,
    /// Relayed head hints parked because their authenticated origin was not
    /// yet transport-routable.
    pub gossip_hints_parked_total: u64,
    /// Parked head hints replayed after their origin became routable.
    pub gossip_hints_replayed_total: u64,
    /// Parked head hints evicted by a cap or aged out before replay.
    pub gossip_hints_evicted_total: u64,
    /// Relayed head hints refused because they alone exceed the byte cap.
    pub gossip_hints_oversized_total: u64,
    /// DocSync replies rejected because they did not match the pending request.
    pub doc_sync_continuations_dropped_total: u64,
    /// Live requests displaced when the pending DocSync table filled.
    pub doc_sync_requests_evicted_total: u64,
    pub pending_dags: usize,
    pub pending_dag_capacity: usize,
    pub pending_dag_high_water: u64,
    /// Durable pending-DAG registrations (may exceed `pending_dags`: records
    /// restored past the in-memory cap wait there until their roots merge).
    pub persisted_pending_dags: usize,
    pub persisted_pending_dag_capacity: usize,
    pub persisted_pending_dag_high_water: u64,
    pub pending_resync_in_flight: bool,
    pub retained_background_tasks: usize,
    /// Current/high-water occupancy and terminal overload counters for the
    /// one shared inbound request scheduler.
    pub request_dispatch: crate::sync::DispatchSnapshot,
    /// Inbound byte budget use per class; empty for transports without one.
    pub inbound_budget: Vec<crate::transport::InboundClassSnapshot>,
    /// Peers held away by `DisconnectPeers`; `None` for transports without a
    /// disconnect gate of their own.
    pub disconnect_gate: Option<crate::transport::DisconnectGateSnapshot>,
    /// Per-peer measurements of our CAR fetches; empty for transports without them.
    pub peer_fetches: Vec<crate::transport::PeerFetchStats>,
    /// What holds each pending-DAG fetch slot (#2571).
    pub pending_dag_fetch_slots: fetch_slots::PendingDagFetchSlots,
    /// Current/high-water occupancy of bounded non-authoritative mutation
    /// gossip/artifact work. Durable head markers are installed before this
    /// pool is entered, so shedding here cannot lose a sync obligation.
    pub non_authoritative_broadcast_tasks: usize,
    pub non_authoritative_broadcast_high_water: usize,
    /// Writes waiting for room in the pending gossip right now, before they
    /// are saved.
    pub non_authoritative_broadcast_waiting: usize,
    /// Writes that have had to wait for room.
    pub non_authoritative_broadcast_waits_total: u64,
    pub non_authoritative_broadcast_rejected_total: u64,
    pub missing_link_retries: u64,
    /// Length, pages, time, preemptions and failures of local missing-link
    /// walks (#2599).
    pub missing_link_walks: crate::sync::MissingLinkWalkSnapshot,
    pub car_requested_cids: u64,
    pub car_present_cids: u64,
    pub car_served_cids: u64,
    pub car_filtered_cids: u64,
    /// Block bytes served in CAR responses.
    pub car_served_bytes: u64,
    /// Blocks fetched CAR responses brought that were already held here,
    /// other than the root each fetch asked for by name.
    pub car_received_already_held: u64,
    /// `car_served_cids` over `car_requested_cids`; 0 before any request.
    pub car_served_per_requested: f64,
    pub provider_rotations: u64,
    /// Providers ranked behind a healthy peer for poor measured fetch health,
    /// summed over roots.
    pub provider_demotions_total: u64,
    /// Providers ranked behind a healthy peer for a recent fast failure,
    /// summed over roots.
    pub provider_cooldown_skips_total: u64,
    pub pending_dag_resolved: u64,
    /// Push-originated missing DAGs durably registered before a success ack.
    pub pending_dag_registered: u64,
    pub pending_dag_expired: u64,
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
    /// Retry-clock ticks that dispatched a due pending-DAG fetch (#1116 stage 2).
    pub pending_dag_retry_dispatched: u64,
    /// Retry-clock/claim attempts that found no due entry (#1116 stage 2).
    pub pending_dag_retry_suppressed: u64,
    /// Due roots deferred because none of their qualified providers is
    /// currently connected. The existing per-root clock owns the next try.
    pub pending_dag_fetch_deferred_unavailable: u64,
    /// Fetches that waited for another fetch of their document to end.
    pub dag_fetch_doc_waits: u64,
    /// Fetches that ran unguarded because the document claim table was full.
    pub dag_fetch_doc_claims_full: u64,
    /// Times the memory of completed roots per document was full and cleared.
    pub dag_fetch_doc_completed_cleared: u64,
    /// Have-closure validations that hit the examined-block cap and dropped a have.
    pub dag_fetch_have_walk_capped: u64,
    /// Fetches deferred because a peer permit or local storage owner was busy.
    /// These release the fetch lease without consuming provider-failure attempts.
    pub pending_dag_fetch_deferred_contention: u64,
    /// Fetches deferred to the per-root clock because providers answered busy.
    pub pending_dag_fetch_deferred_busy: u64,
    /// Rooted CAR replies received from a provider that shed the request.
    pub car_busy_responses: u64,
    /// Rotations past a provider that answered busy, without stall budget.
    pub provider_busy_rotations: u64,
    /// Roots whose bounded fetch exhausted all attempts/providers.
    pub pending_dag_fetch_exhausted: u64,
    /// Durable pending-DAG obligations discharged by terminal merge/mark.
    pub pending_dag_terminal_merged: u64,
    /// Milliseconds until the earliest due receiver obligation, including a
    /// complete DAG awaiting a terminal merge outcome.
    pub next_pending_retry_in_ms: Option<u64>,
    /// Pending-DAG roots quarantined after a deterministic merge rejection
    /// (#1128); see `SyncManager::quarantine_pending_dag`.
    pub pending_dag_terminal_quarantined: u64,
    /// Current gauge of quarantined pending-DAG roots (#1128).
    pub quarantined_pending_dags: usize,
    /// One line per tracked peer: when it was last seen and last synced.
    pub peers: Vec<crate::sync::peer_state::PeerSummary>,
    /// Median and largest per-root estimate of a slow, unshed, incomplete
    /// attempt's duration, over pending roots that have one.
    pub pending_dag_attempt_ewma_median_ms: Option<u64>,
    pub pending_dag_attempt_ewma_max_ms: Option<u64>,
    /// Median per-root estimate of attempts that left the root as it was.
    pub pending_dag_no_progress_median_ppm: Option<u64>,
    /// Dispatch passes whose due order the 1 s tie-break would have changed.
    /// Measured only: dispatch keeps due-time order.
    pub pending_dag_tie_reorders: u64,
    /// Pushed documents the receive gate refused, each counted once settled:
    /// on arrival, nothing stored; on a fetched CAR, nothing of it imported
    /// and its root discharged.
    pub receive_gate_refusals: u64,
    /// Per source peer: pending entries held now and over recent minutes.
    pub pending_dag_peer_occupancy: Vec<crate::sync::arbitration::PendingPeerOccupancy>,
    /// Committed writes' gossip broadcasts that reached their topics, a
    /// topic no peer subscribes to included.
    pub broadcast_announced_total: u64,
    /// Committed writes' gossip broadcasts that failed: the write is stored
    /// but was not announced.
    pub broadcast_failed_total: u64,
}

struct ShutdownSignal {
    is_shutting_down: AtomicBool,
    /// Wakes tasks parked in [`SyncShutdownHandle::cancelled`] the moment
    /// shutdown begins, so a periodic loop exits on the signal instead of at
    /// the end of its sleep. Carries no state of its own; `is_shutting_down`
    /// remains the single source of truth and stays a plain atomic because it
    /// is read on hot paths.
    shutdown_notify: Notify,
}

/// A shutdown signal that does not keep the coordinator's task registry alive.
/// Background tasks hold this rather than the whole handle, so a tracked task's
/// future cannot form a cycle through `SyncShutdownState::background_tasks`.
#[derive(Clone)]
pub(super) struct SyncShutdownSignal {
    signal: Arc<ShutdownSignal>,
}

impl SyncShutdownSignal {
    pub(super) fn is_shutting_down(&self) -> bool {
        self.signal.is_shutting_down.load(Ordering::Acquire)
    }

    pub(super) async fn cancelled(&self) {
        let notified = self.signal.shutdown_notify.notified();
        if self.is_shutting_down() {
            return;
        }
        notified.await;
    }
}

struct SyncShutdownState {
    signal: Arc<ShutdownSignal>,
    shutdown_complete: Shared<oneshot::Receiver<()>>,
    /// Popped by value by the shutdown winner, so a cancelled or panicking
    /// drain still closes the channel by dropping the sender.
    shutdown_complete_tx: SegQueue<oneshot::Sender<()>>,
    /// Every retained handle, pending-DAG fetches included; the registry
    /// below keeps only their reservations and generation-scoped leases.
    background_tasks: SegQueue<TrackedTask>,
    /// Registrations admitted before shutdown began. The drain waits for
    /// zero before it takes the queue, including work queued on the edge.
    task_registry_accesses: AtomicUsize,
    task_registry_idle: Event,
    non_authoritative_broadcast_slots: Arc<regolith::sync::Semaphore>,
    non_authoritative_broadcast_high_water: AtomicUsize,
    non_authoritative_broadcast_rejected: AtomicU64,
    /// Scheduled and running poll fetches keyed by pending-DAG root. One
    /// registry bounds the event handoff and the retained task, so there is no
    /// hidden pre-semaphore task queue (#1159).
    pending_dag_fetch_task_limit: usize,
    /// Wakes the existing retry clock after an owned task or merge releases capacity.
    pending_dag_capacity_released: Notify,
    pending_dag_fetch_tasks: Atom<RapidHashMap<Cid, PendingDagFetchTask>>,
    /// Where the coordinator's network work runs.
    network: crate::network::Network,
}

struct TaskRegistryAccess(Arc<SyncShutdownState>);

impl TaskRegistryAccess {
    fn register_task(&self, task: TrackedTask) {
        self.prune_finished_tasks();
        self.0.background_tasks.push(task);
    }

    fn prune_finished_tasks(&self) {
        let tasks = &self.0.background_tasks;
        for _ in 0..tasks.len() {
            let Some(task) = tasks.pop() else {
                break;
            };
            if !task.is_finished() {
                tasks.push(task);
            }
        }
    }
}

impl Drop for TaskRegistryAccess {
    fn drop(&mut self) {
        if self.0.task_registry_accesses.fetch_sub(1, Ordering::SeqCst) == 1
            && self.0.signal.is_shutting_down.load(Ordering::SeqCst)
        {
            self.0.task_registry_idle.set();
        }
    }
}

/// Blocks served per wanted CID: near 1 when fetches are exact.
fn served_per_requested(served: u64, requested: u64) -> f64 {
    if requested == 0 {
        0.0
    } else {
        served as f64 / requested as f64
    }
}

/// One held pending-DAG fetch slot: the peer whose root it serves, and the
/// state holding it.
#[derive(Clone)]
struct PendingDagFetchTask {
    /// The root's source peer, in the peer-id form the sync status reports.
    /// `None` for a root no caller named an origin for, such as a restored
    /// durable record without one.
    peer: Option<Arc<str>>,
    /// The document whose fetch this slot serves. Roots of one document share
    /// its claim and run one at a time, so only one of them may hold a slot.
    doc_id: Option<Arc<str>>,
    state: PendingDagFetchState,
}

#[derive(Clone)]
enum PendingDagFetchState {
    Scheduled,
    Claimed(std::sync::Weak<()>),
    Running(std::sync::Weak<()>),
    Merging(std::sync::Weak<()>),
}

impl PendingDagFetchTask {
    fn scheduled(peer: Option<&str>, doc_id: Option<&str>) -> Self {
        Self {
            peer: peer.map(Arc::from),
            doc_id: doc_id.map(Arc::from),
            state: PendingDagFetchState::Scheduled,
        }
    }

    /// This slot in `state`, keeping the peer and document it serves.
    fn in_state(&self, state: PendingDagFetchState) -> Self {
        Self {
            peer: self.peer.clone(),
            doc_id: self.doc_id.clone(),
            state,
        }
    }

    fn is_live(&self) -> bool {
        match &self.state {
            PendingDagFetchState::Scheduled => true,
            PendingDagFetchState::Claimed(owner)
            | PendingDagFetchState::Running(owner)
            | PendingDagFetchState::Merging(owner) => owner.strong_count() != 0,
        }
    }

    fn is_scheduled(&self) -> bool {
        matches!(self.state, PendingDagFetchState::Scheduled)
    }

    fn is_running(&self) -> bool {
        matches!(self.state, PendingDagFetchState::Running(_))
    }

    /// Whether this slot is `generation`'s, in any claimed state: a later
    /// owner's slot must not be released by an earlier owner's drop.
    fn holds_generation(&self, generation: &std::sync::Weak<()>) -> bool {
        match &self.state {
            PendingDagFetchState::Scheduled => false,
            PendingDagFetchState::Claimed(owner)
            | PendingDagFetchState::Running(owner)
            | PendingDagFetchState::Merging(owner) => owner.ptr_eq(generation),
        }
    }

    /// Whether this slot is claimed for `generation` and not yet running.
    fn is_claimed_by(&self, generation: &std::sync::Weak<()>) -> bool {
        matches!(&self.state, PendingDagFetchState::Claimed(owner) if owner.ptr_eq(generation))
    }
}

/// Owns a pending-work slot through every return, panic or cancellation. Its
/// generation prevents a late destructor from releasing a replacement owner.
/// The token stays live throughout Drop, including before the release is visible.
pub(crate) struct PendingDagWorkOwner {
    shutdown: SyncShutdownHandle,
    root_cid: Cid,
    generation: Arc<()>,
}

impl Drop for PendingDagWorkOwner {
    fn drop(&mut self) {
        let generation = Arc::downgrade(&self.generation);
        let mut released = false;
        self.shutdown.inner.pending_dag_fetch_tasks.rcu(|current| {
            let mut next = current.clone();
            released = next
                .get(&self.root_cid)
                .is_some_and(|task| task.holds_generation(&generation));
            if released {
                next.remove(&self.root_cid);
            }
            next
        });
        if released && !self.shutdown.is_shutting_down() {
            self.shutdown
                .inner
                .pending_dag_capacity_released
                .notify_one();
        }
    }
}

const BACKGROUND_TASK_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);
const BACKGROUND_TASK_ABORT_TIMEOUT: Duration = Duration::from_secs(5);
const NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT: usize = 32;

/// Shared limiter for poll-based DAG fetches.
///
/// The global semaphore bounds total resource usage, while the per-peer
/// semaphore prevents one source peer from queueing enough fetches to occupy
/// every global permit.
#[derive(Clone)]
pub(crate) struct DagFetchLimiter {
    global: Arc<Semaphore>,
    per_peer: Arc<HopscotchMap<String, Arc<Semaphore>, rapidhash::fast::RandomState>>,
    /// Set at shutdown: every waiting and later acquire gives up.
    closed: Arc<Event>,
    peer_limit: usize,
    /// Roots a reply-driven fetch is running for, with the trust it merges under.
    roots: Arc<HopscotchMap<RootKey, (), rapidhash::fast::RandomState>>,
    /// Documents a fetch is running for. Model: proofs/tla/DocFetchClaim.tla.
    docs: Arc<doc_claim::DocClaims>,
    doc_completed: Arc<doc_claim::DocCompleted>,
    provider_health: Arc<provider_health::ProviderHealth>,
}

/// A root and the collections its fetch merges as an explicit replicator.
/// A fetch merges with its replier's trust, so a reply waits only behind a
/// fetch that carries the same trust.
type RootKey = (cid::Cid, Vec<String>);

/// Held while one fetch of a root runs; dropping it lets the next reply fetch.
/// Model: proofs/tla/RootSingleFlight.tla.
pub(crate) struct RootClaim {
    roots: Arc<HopscotchMap<RootKey, (), rapidhash::fast::RandomState>>,
    key: RootKey,
}

impl Drop for RootClaim {
    fn drop(&mut self) {
        self.roots.remove(&self.key);
    }
}

pub(crate) struct DagFetchPermits {
    _global: OwnedSemaphorePermit,
    _peer: OwnedSemaphorePermit,
}

impl DagFetchLimiter {
    pub(crate) fn new(global_limit: usize) -> Self {
        let global_limit = global_limit.max(1);
        Self {
            global: Arc::new(Semaphore::new(global_limit)),
            per_peer: Arc::new(HopscotchMap::with_hasher(
                rapidhash::fast::RandomState::default(),
            )),
            closed: Arc::default(),
            peer_limit: global_limit.saturating_sub(1).max(1),
            roots: Arc::new(HopscotchMap::with_hasher(
                rapidhash::fast::RandomState::default(),
            )),
            docs: Arc::new(HopscotchMap::with_hasher(
                rapidhash::fast::RandomState::default(),
            )),
            doc_completed: Arc::new(HopscotchMap::with_hasher(
                rapidhash::fast::RandomState::default(),
            )),
            provider_health: Arc::default(),
        }
    }

    pub(crate) fn provider_health(&self) -> &provider_health::ProviderHealth {
        &self.provider_health
    }

    /// Claims `root` for one fetch trusted as an explicit replicator of
    /// `trusted_collections`, or `None` while another fetch with that trust
    /// holds it. That fetch already tries every connected peer, so a reply
    /// that finds the claim held has nothing to add.
    pub(crate) fn claim_root(
        &self,
        root: cid::Cid,
        mut trusted_collections: Vec<String>,
    ) -> Option<RootClaim> {
        trusted_collections.sort_unstable();
        trusted_collections.dedup();
        let key = (root, trusted_collections);
        self.roots
            .insert_if_absent(key.clone(), ())
            .is_none()
            .then(|| RootClaim {
                roots: Arc::clone(&self.roots),
                key,
            })
    }

    fn peer_semaphore(&self, source_peer: &str) -> Arc<Semaphore> {
        match self.per_peer.get(source_peer) {
            Some(semaphore) => semaphore,
            None => self.per_peer.get_or_insert(
                source_peer.to_string(),
                Arc::new(Semaphore::new(self.peer_limit)),
            ),
        }
    }

    /// Takes one of `source_peer`'s permits if one is free now, without
    /// waiting. Unlike tokio's semaphore, regolith's lets a request take free
    /// permits while others wait (up to its bypass bound), so this can pass a
    /// queued fetch of the same peer.
    pub(crate) fn try_reserve_peer(&self, source_peer: &str) -> Option<OwnedSemaphorePermit> {
        if self.closed.is_set() {
            return None;
        }
        self.peer_semaphore(source_peer)
            .acquire_owned(1)
            .now_or_never()
    }

    /// Waits for `source_peer`'s permit, unless the fetch already holds one
    /// (`reserved`), then for a global one.
    pub(crate) async fn acquire(
        &self,
        source_peer: &PeerId,
        reserved: Option<OwnedSemaphorePermit>,
    ) -> Option<DagFetchPermits> {
        let peer_semaphore = self.peer_semaphore(source_peer.as_str());
        let permits = async {
            let peer_permit = match reserved {
                Some(permit) => permit,
                None => peer_semaphore.acquire_owned(1).await,
            };
            let global_permit = self.global.acquire_owned(1).await;
            DagFetchPermits {
                _global: global_permit,
                _peer: peer_permit,
            }
        };
        futures::select_biased! {
            () = self.closed.wait().fuse() => None,
            permits = permits.fuse() => Some(permits),
        }
    }

    /// Whether a fetch that holds its source peer's permit gets a global one
    /// without waiting.
    pub(crate) fn has_global_permit(&self) -> bool {
        self.global.available_permits() > 0
    }

    fn close(&self) {
        self.closed.set();
    }
}

/// Shared shutdown state for coordinator-owned background replication work.
#[derive(Clone)]
pub struct SyncShutdownHandle {
    inner: Arc<SyncShutdownState>,
}

impl SyncShutdownHandle {
    fn new(pending_dag_fetch_task_limit: usize, network: crate::network::Network) -> Self {
        let (sender, shutdown_complete) = oneshot::channel();
        let shutdown_complete_tx = SegQueue::new();
        shutdown_complete_tx.push(sender);
        Self {
            inner: Arc::new(SyncShutdownState {
                network,
                signal: Arc::new(ShutdownSignal {
                    is_shutting_down: AtomicBool::new(false),
                    shutdown_notify: Notify::new(),
                }),
                shutdown_complete: shutdown_complete.shared(),
                shutdown_complete_tx,
                background_tasks: SegQueue::new(),
                task_registry_accesses: AtomicUsize::new(0),
                task_registry_idle: Event::new(),
                non_authoritative_broadcast_slots: Arc::new(regolith::sync::Semaphore::new(
                    NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT,
                )),
                non_authoritative_broadcast_high_water: AtomicUsize::new(0),
                non_authoritative_broadcast_rejected: AtomicU64::new(0),
                pending_dag_capacity_released: Notify::new(),
                pending_dag_fetch_task_limit: pending_dag_fetch_task_limit.max(1),
                pending_dag_fetch_tasks: Atom::new(RapidHashMap::new()),
            }),
        }
    }

    fn begin_shutdown(&self) -> bool {
        let won = !self
            .inner
            .signal
            .is_shutting_down
            .swap(true, Ordering::SeqCst);
        if won {
            // Wake every parked `cancelled()` waiter. Ordering matters: the
            // flag is set first, so a waiter that registers between the swap
            // and this call observes the flag and never parks.
            self.inner.signal.shutdown_notify.notify_waiters();
        }
        won
    }

    pub fn is_shutting_down(&self) -> bool {
        self.inner.signal.is_shutting_down.load(Ordering::Acquire)
    }

    /// A signal-only clone for background tasks, avoiding a task-registry cycle.
    pub(super) fn cancellation_signal(&self) -> SyncShutdownSignal {
        SyncShutdownSignal {
            signal: Arc::clone(&self.inner.signal),
        }
    }

    /// Resolves as soon as shutdown begins, and immediately if it already has.
    ///
    /// Periodic loops select on this against their sleep so they exit on the
    /// signal rather than at the end of an interval, matching Go's
    /// `select { case <-ctx.Done(): ... }` shape in
    /// `internal/db/p2p/replicator.go`.
    pub async fn cancelled(&self) {
        // Register before observing the flag: a `notify_waiters` that lands
        // after this point wakes us, and one that landed before it is
        // reflected in the flag we are about to read. Checking first would
        // leave a window where neither happens and the caller parks forever.
        let notified = self.inner.signal.shutdown_notify.notified();

        if self.is_shutting_down() {
            return;
        }

        notified.await;
    }

    /// Wait for registered tasks within the graceful and cancellation budgets.
    /// Concurrent callers share teardown; cancelling a caller does not stop it.
    pub async fn shutdown(&self) {
        let complete = self.inner.shutdown_complete.clone();
        if self.begin_shutdown() {
            let shutdown = self.clone();
            // The drain owns the only sender, so cancellation or panic closes
            // the channel instead of leaving other shutdown callers parked.
            // It runs on the coordinator's network edge: the caller may be a
            // plain thread with no runtime. A closed edge refuses it, and the
            // tracked tasks hold the coordinator alive, so the caller runs it.
            let sender = self.inner.shutdown_complete_tx.pop();
            let drain = async move {
                shutdown
                    .drain_background_tasks(BACKGROUND_TASK_SHUTDOWN_TIMEOUT)
                    .await;
                if let Some(sender) = sender {
                    let _ = sender.send(());
                }
            };
            if let Err(drain) = self.network().try_spawn(drain) {
                drain.await;
            }
        }
        if complete.await.is_err() {
            tracing::warn!("Coordinator shutdown drain stopped before completing");
        }
    }

    /// Where the coordinator's network work runs.
    pub fn network(&self) -> crate::network::Network {
        self.inner.network.clone()
    }

    fn spawn_task<F>(&self, future: F) -> bool
    where
        F: std::future::Future<Output = ()> + MaybeSend + 'static,
    {
        self.spawn_task_boxed(Box::pin(future))
    }

    #[inline(never)]
    fn spawn_task_boxed(&self, future: MaybeBoxFuture<'static, ()>) -> bool {
        // The edge handle can submit from a database worker. Register the
        // returned task here so shutdown also sees work queued on the edge.
        let Some(access) = self.begin_task_registry_access() else {
            return false;
        };
        // A pool worker has no reactor. Spawning there would panic before
        // the task can run, so registration and execution cross to the edge.
        let network = self.network();
        if let Some(edge) = network.crossing() {
            let handle = self.clone();
            drop(edge.spawn(async move {
                handle.spawn_here(future, access);
            }));
        } else {
            self.spawn_here(future, access);
        }
        true
    }

    fn spawn_here(&self, future: MaybeBoxFuture<'static, ()>, access: TaskRegistryAccess) {
        access.register_task(TrackedTask::spawn_boxed(self.network().edge(), future));
    }

    fn begin_task_registry_access(&self) -> Option<TaskRegistryAccess> {
        // Announce before reading the flag so the drain sees every admitted
        // access, including a registration that has yet to publish its handle.
        self.inner
            .task_registry_accesses
            .fetch_add(1, Ordering::SeqCst);
        let access = TaskRegistryAccess(Arc::clone(&self.inner));
        (!self.inner.signal.is_shutting_down.load(Ordering::SeqCst)).then_some(access)
    }

    fn try_acquire_non_authoritative_broadcast_slot(
        &self,
    ) -> Option<regolith::sync::OwnedSemaphorePermit> {
        let Some(permit) = self
            .inner
            .non_authoritative_broadcast_slots
            .acquire_owned(1)
            .now_or_never()
        else {
            self.inner
                .non_authoritative_broadcast_rejected
                .fetch_add(1, Ordering::Relaxed);
            return None;
        };
        self.record_broadcast_high_water();
        Some(permit)
    }

    /// Count broadcast work dropped or run inline because its wait failed.
    fn count_broadcast_rejected(&self) {
        self.inner
            .non_authoritative_broadcast_rejected
            .fetch_add(1, Ordering::Relaxed);
    }

    /// A broadcast slot, waiting for one to free while the pool is full. The
    /// wait keeps its place in the slots' queue however long the queue is;
    /// `None`, which is counted, only once no publish finished for a whole
    /// `deadline` (#4804).
    async fn acquire_non_authoritative_broadcast_slot(
        &self,
        room: &broadcast_room::BroadcastRoom,
        deadline: Duration,
    ) -> Option<regolith::sync::OwnedSemaphorePermit> {
        let network = self.network();
        let mut slot = std::pin::pin!(self
            .inner
            .non_authoritative_broadcast_slots
            .acquire_owned(1));
        loop {
            let seen = room.finished();
            if let Ok(permit) = network.timeout(deadline, slot.as_mut()).await {
                self.record_broadcast_high_water();
                return Some(permit);
            }
            if room.stuck_since(seen) {
                self.count_broadcast_rejected();
                return None;
            }
        }
    }

    fn record_broadcast_high_water(&self) {
        let current = NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT.saturating_sub(
            self.inner
                .non_authoritative_broadcast_slots
                .available_permits(),
        );
        self.inner
            .non_authoritative_broadcast_high_water
            .fetch_max(current, Ordering::Relaxed);
    }

    fn non_authoritative_broadcast_stats(&self) -> (usize, usize, u64) {
        (
            NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT.saturating_sub(
                self.inner
                    .non_authoritative_broadcast_slots
                    .available_permits(),
            ),
            self.inner
                .non_authoritative_broadcast_high_water
                .load(Ordering::Relaxed),
            self.inner
                .non_authoritative_broadcast_rejected
                .load(Ordering::Relaxed),
        )
    }

    fn prune_pending_dag_fetches(
        tasks: &RapidHashMap<Cid, PendingDagFetchTask>,
    ) -> RapidHashMap<Cid, PendingDagFetchTask> {
        tasks
            .iter()
            .filter(|(_, task)| task.is_live())
            .map(|(root_cid, task)| (*root_cid, task.clone()))
            .collect()
    }

    /// Reserve a slot for `root_cid`, naming the peer its root came from so
    /// the sync status can report which peer each held slot serves.
    ///
    /// Roots of one document run one at a time behind its claim, so a live
    /// slot already serving the document takes the slot instead: a waiting
    /// root must not hold a pending-fetch slot that another document needs.
    fn reserve_pending_dag_fetch(
        &self,
        root_cid: Cid,
        source_peer: Option<&str>,
        doc_id: Option<&str>,
    ) -> bool {
        let mut reserved = false;
        self.inner.pending_dag_fetch_tasks.rcu(|current| {
            let mut next = Self::prune_pending_dag_fetches(current);
            let document_has_slot = doc_id.is_some_and(|doc_id| {
                next.values()
                    .any(|task| task.doc_id.as_deref() == Some(doc_id))
            });
            reserved = !self.is_shutting_down()
                && !next.contains_key(&root_cid)
                && !document_has_slot
                && next.len() < self.inner.pending_dag_fetch_task_limit;
            if reserved {
                next.insert(
                    root_cid,
                    PendingDagFetchTask::scheduled(source_peer, doc_id),
                );
            }
            next
        });
        reserved
    }

    fn release_pending_dag_fetch_reservation(&self, root_cid: &Cid) {
        let mut released = false;
        self.inner.pending_dag_fetch_tasks.rcu(|current| {
            let mut next = current.clone();
            released = next
                .get(root_cid)
                .is_some_and(PendingDagFetchTask::is_scheduled);
            if released {
                next.remove(root_cid);
            }
            next
        });
        if released && !self.is_shutting_down() {
            self.inner.pending_dag_capacity_released.notify_one();
        }
    }

    fn pending_dag_work_owner(&self, root_cid: Cid) -> Arc<PendingDagWorkOwner> {
        Arc::new(PendingDagWorkOwner {
            shutdown: self.clone(),
            root_cid,
            generation: Arc::new(()),
        })
    }

    fn claim_pending_dag_merge(&self, root_cid: Cid) -> Option<Arc<PendingDagWorkOwner>> {
        if !self.inner.pending_dag_fetch_tasks.peek(|tasks| {
            tasks
                .get(&root_cid)
                .is_some_and(PendingDagFetchTask::is_scheduled)
        }) {
            return None;
        }
        let owner = self.pending_dag_work_owner(root_cid);
        let mut claimed = false;
        self.inner.pending_dag_fetch_tasks.rcu(|current| {
            let mut next = current.clone();
            claimed = next
                .get(&root_cid)
                .is_some_and(PendingDagFetchTask::is_scheduled);
            if claimed {
                let slot = next
                    .get_mut(&root_cid)
                    .expect("the scheduled slot was just seen");
                slot.state = PendingDagFetchState::Merging(Arc::downgrade(&owner.generation));
            }
            next
        });
        claimed.then_some(owner)
    }

    fn available_pending_dag_fetch_slots(&self) -> usize {
        self.inner
            .pending_dag_fetch_task_limit
            .saturating_sub(self.pending_dag_fetch_count())
    }

    /// Live registry entries, after retiring finished fetches. Only publishes
    /// a new registry when something finished.
    fn pending_dag_fetch_count(&self) -> usize {
        let (all_live, len) = self.inner.pending_dag_fetch_tasks.peek(|tasks| {
            (
                tasks.values().all(PendingDagFetchTask::is_live),
                tasks.len(),
            )
        });
        if all_live {
            return len;
        }
        let mut count = 0;
        self.inner.pending_dag_fetch_tasks.rcu(|current| {
            let next = Self::prune_pending_dag_fetches(current);
            count = next.len();
            next
        });
        count
    }

    fn spawn_pending_dag_fetch(
        &self,
        root_cid: Cid,
        source_peer: Option<&str>,
        future: MaybeBoxFuture<'static, ()>,
    ) -> Option<TrackedAbort> {
        let access = self.begin_task_registry_access()?;
        let owner = self.pending_dag_work_owner(root_cid);
        let mut claimed = false;
        self.inner.pending_dag_fetch_tasks.rcu(|current| {
            let mut next = Self::prune_pending_dag_fetches(current);
            claimed = !self.is_shutting_down()
                && match next.get(&root_cid) {
                    Some(task) => task.is_scheduled(),
                    None => next.len() < self.inner.pending_dag_fetch_task_limit,
                };
            if claimed {
                let generation = PendingDagFetchState::Claimed(Arc::downgrade(&owner.generation));
                // A reservation made by the retry clock already names the
                // peer and document; a direct spawn names the peer it was
                // handed and no document.
                let slot = match next.get(&root_cid) {
                    Some(task) => task.in_state(generation),
                    None => PendingDagFetchTask {
                        peer: source_peer.map(Arc::from),
                        doc_id: None,
                        state: generation,
                    },
                };
                next.insert(root_cid, slot);
            }
            next
        });
        if !claimed {
            return None;
        }

        let shutdown = self.clone();
        let task_owner = Arc::clone(&owner);
        let task = TrackedTask::spawn_boxed(
            self.network().edge(),
            Box::pin(async move {
                let _owner = task_owner;
                futures::select! {
                    _ = shutdown.cancelled().fuse() => {}
                    _ = future.fuse() => {}
                }
            }),
        );
        let abort = task.abort_handle();
        self.inner.pending_dag_fetch_tasks.rcu(|current| {
            let mut next = current.clone();
            let running = PendingDagFetchState::Running(Arc::downgrade(&owner.generation));
            let slot = next
                .get(&root_cid)
                .filter(|task| task.is_claimed_by(&Arc::downgrade(&owner.generation)))
                .map(|task| task.in_state(running));
            if let Some(slot) = slot {
                next.insert(root_cid, slot);
            }
            next
        });
        // Keep the slot live until Running is installed even if the spawned
        // future completes before this thread finishes its registration.
        access.register_task(task);
        drop(owner);
        Some(abort)
    }

    /// Number of live retained background task handles. Prunes finished
    /// handles first so a burst of completed tasks does not overstate live
    /// work between registrations.
    pub fn retained_task_count(&self) -> usize {
        if let Some(access) = self.begin_task_registry_access() {
            access.prune_finished_tasks();
        }
        let reservations = self.inner.pending_dag_fetch_tasks.peek(|tasks| {
            tasks
                .values()
                .filter(|task| task.is_live() && !task.is_running())
                .count()
        });
        self.inner.background_tasks.len() + reservations
    }

    async fn drain_background_tasks(&self, timeout: Duration) {
        if self.inner.task_registry_accesses.load(Ordering::SeqCst) != 0 {
            self.inner.task_registry_idle.wait().await;
        }
        self.inner
            .pending_dag_fetch_tasks
            .store(RapidHashMap::new());
        let mut handles = Vec::new();
        while let Some(task) = self.inner.background_tasks.pop() {
            handles.push(task);
        }

        let network = self.network();
        let deadline = crate::rt::time::Instant::now() + timeout;
        let mut handles = handles
            .into_iter()
            .map(|task| (task.abort_handle(), Box::pin(task)))
            .collect::<Vec<_>>()
            .into_iter();
        while let Some((abort, mut handle)) = handles.next() {
            let result = network
                .timeout(
                    deadline.saturating_duration_since(crate::rt::time::Instant::now()),
                    &mut handle,
                )
                .await;
            if let Ok(Err(error)) = &result {
                if matches!(error, crate::Error::Edge(EdgeError::Panicked(_))) {
                    tracing::warn!(%error, "Coordinator background task panicked");
                }
            }
            if result.is_err() {
                tracing::debug!(
                    timeout_ms = timeout.as_millis() as u64,
                    "Coordinator background task exceeded shutdown drain window; aborting remaining tasks"
                );
                abort.abort();
                for (pending, _) in handles.as_slice() {
                    pending.abort();
                }
                let remaining = handles.len() + 1;
                let join = async move {
                    for (_, pending) in std::iter::once((abort, handle)).chain(handles) {
                        if let Err(error) = pending.await {
                            if matches!(error, crate::Error::Edge(EdgeError::Panicked(_))) {
                                tracing::warn!(%error, "Coordinator background task panicked");
                            }
                        }
                    }
                };
                if network
                    .timeout(BACKGROUND_TASK_ABORT_TIMEOUT, join)
                    .await
                    .is_err()
                {
                    tracing::warn!(remaining, "Timed out joining cancelled coordinator tasks");
                }
                return;
            }
        }
    }
}

/// Runtime services and async limits used by coordinator handlers.
#[derive(Clone)]
pub(super) struct SyncRuntime {
    /// Transport for sending responses and managing connections.
    pub(super) transport: DynTransport,

    /// Broadcaster for publishing updates.
    pub(super) broadcaster: Broadcaster,

    /// Channel for reporting durable retry updates to the host runtime.
    /// Behind a shared slot so the fixed push workers observe a channel that
    /// is installed after construction (`set_failure_channel`).
    pub(super) failure_tx: Arc<AtomOption<mpsc::Sender<PushFailure>>>,

    /// What the recorder draining `failure_tx` holds and does.
    pub(super) failure_recorder: Arc<crate::sync::FailureRecorderStats>,

    /// Limiter for concurrent DAG fetch tasks (configurable via SyncConfig).
    pub(super) dag_fetch_limiter: DagFetchLimiter,

    /// Bounded admission queue for outbound replicator pushes, drained by the
    /// fixed worker pool spawned at construction (#1099).
    pub(super) push_backlog: Arc<super::push_backlog::PushBacklog>,

    pub(super) broadcast_coalescer: Arc<super::broadcast_coalescer::BroadcastCoalescer>,

    /// Temporary per-peer CAR grants scoped to DAGs in active outbound pushes.
    pub(super) selective_car_access: Arc<selective_car_access::SelectiveCarAccess>,

    /// Per-peer rate limiter for gossip dispatch (abuse ladder; drop-only).
    pub(super) rate_limiter: Arc<PeerRateLimiter>,

    /// Per-peer rate limiter for request intake. Refusals are nacked with
    /// `RATE_LIMITED_MESSAGE`; a sender retains its marker and retries on the
    /// durable document ladder.
    pub(super) request_rate_limiter: Arc<PeerRateLimiter>,

    /// Maximum document IDs accepted in a single DocSync request.
    pub(super) max_doc_sync_request_doc_ids: usize,

    /// How long nothing may be published before a saved write's gossip is
    /// given up.
    pub(super) broadcast_wait_deadline: Duration,

    /// The byte budget for saved writes' gossip waiting to be published.
    pub(super) broadcast_room: Arc<broadcast_room::BroadcastRoom>,

    /// How many announcements may be signed at once. Signing is CPU work on
    /// the network's cores, so it leaves one of them to the network's tasks.
    pub(super) origin_signers: Arc<regolith::sync::Semaphore>,

    /// Shutdown state for coordinator-owned background tasks.
    pub(super) shutdown: SyncShutdownHandle,

    /// Instance-local admission and lifecycle diagnostics for the shared
    /// transport event dispatcher.
    pub(super) dispatch_diagnostics: Arc<crate::sync::DispatchDiagnostics>,

    /// Filter matcher used to evaluate replication filters during push.
    pub(super) filter_matcher: Arc<dyn ReplicationFilterMatcher>,

    /// Whether local document broadcasts also publish on per-document topics.
    pub(super) publish_document_topics: bool,

    /// Per-coordinator rate-limit gates for broadcast failure summary logs.
    pub(super) broadcast_failure_gates: Arc<failure_gate::BroadcastFailureGates>,
}

/// Build the late-bound document ACP cell. On wasm the trait object is
/// intentionally single-threaded, so the shared `Arc` is for coordinator
/// clones on one thread rather than cross-thread sending.
#[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
pub(super) fn new_document_acp_cell() -> Arc<regolith::sync::OnceCell<Arc<dyn DocumentACP>>> {
    Arc::new(regolith::sync::OnceCell::new())
}

/// Access control and peer identity state for the coordinator.
pub(super) struct SyncAccessState {
    /// Peer state tracker.
    pub(super) peer_state: Arc<PeerStateTracker>,

    /// Local peer ID (for creator field in broadcasts).
    pub(super) local_peer_id: String,

    /// Access control mode.
    pub(super) access_mode: AccessMode,

    /// Replicator registry for access control checks.
    pub(super) replicators: Arc<ReplicatorRegistry>,

    /// Gossip messages rejected by the receive-side direction guard.
    pub(super) gossip_direction_filtered: AtomicU64,

    /// Documents this node follows on their document topics.
    pub(super) followed_documents: Arc<FollowedDocuments>,

    /// Document-topic gossip messages dropped because the document is no
    /// longer followed.
    pub(super) gossip_unfollowed_dropped: AtomicU64,

    /// Relayed head hints waiting for their authenticated origin to become
    /// transport-routable.
    pub(super) parked_hints: parked_hints::ParkedHeadHints,
}

/// A set of document IDs.
pub type FollowedDocuments = kovan_map::HopscotchMap<String, (), rapidhash::fast::RandomState>;

/// Subscription and document head support state for the coordinator.
#[derive(Clone)]
pub(super) struct SyncSubscriptionState {
    /// Collection topic subscriptions: the durable desired set and the live
    /// topics.
    collections: subscriptions::CollectionSubscriptions,

    /// Document head provider for DocSync responses.
    pub(super) head_provider: Arc<dyn DocumentHeadProvider>,
}

/// Coordinator for P2P synchronization.
///
/// This is the main integration point between the P2P layer and the database.
pub struct SyncCoordinator {
    /// Runtime services and async coordination primitives.
    pub(super) runtime: SyncRuntime,

    /// Sync manager for block storage.
    pub(super) manager: Arc<SyncManager>,

    /// Access control and peer identity state.
    pub(super) access: Arc<SyncAccessState>,

    /// Subscription and doc-sync support state.
    pub(super) subscriptions: SyncSubscriptionState,

    /// Replies this node is waiting for from DocSync requests it sent.
    pub(super) doc_sync_requests: Arc<crate::sync::doc_sync_continuation::DocSyncRequestTable>,

    /// Shared peer-authorization backend. Used by both the two-stream
    /// access helpers and the `pubsub_rpc` handlers so both paths make
    /// the same decision for the same peer state.
    pub(super) authorizer: Arc<authorizer::RuntimeAuthorizer>,

    /// CID-aware block classifier the CAR serve path reads blocks through.
    pub(super) classifier: Arc<dyn crate::access::BlockClassifier>,

    /// Late-bound ACP resolver/gate for the CAR serve path.
    pub(super) serve_acp: Arc<crate::access::LateBoundServeAcp>,

    /// Resumable progress for rooted CAR authorization walks that exhausted a
    /// budget, so a retried request continues the traversal (#1727).
    pub(super) rooted_authorization:
        Arc<crate::sync::car_authorization::RootedAuthorizationProgress>,

    /// Optional document ACP used for local ACP relationship snapshot replay.
    pub(super) document_acp: Arc<regolith::sync::OnceCell<Arc<dyn DocumentACP>>>,

    /// KMS pubsub transport. Set by the embedded-node layer when a transport
    /// that supports raw gossip is in use. Left empty otherwise.
    #[cfg(feature = "kms")]
    pub(super) kms_transport: Arc<regolith::sync::OnceCell<Arc<crate::kms::PubsubKeyTransport>>>,
}

impl Clone for SyncCoordinator {
    fn clone(&self) -> Self {
        Self {
            runtime: self.runtime.clone(),
            manager: Arc::clone(&self.manager),
            access: Arc::clone(&self.access),
            subscriptions: self.subscriptions.clone(),
            doc_sync_requests: Arc::clone(&self.doc_sync_requests),
            authorizer: Arc::clone(&self.authorizer),
            classifier: Arc::clone(&self.classifier),
            serve_acp: Arc::clone(&self.serve_acp),
            rooted_authorization: Arc::clone(&self.rooted_authorization),
            document_acp: Arc::clone(&self.document_acp),
            #[cfg(feature = "kms")]
            kms_transport: Arc::clone(&self.kms_transport),
        }
    }
}

impl SyncCoordinator {
    /// Drain one transport event stream through the shared bounded scheduler.
    pub async fn run_event_dispatcher<E, Source, Handler, HandlerFuture>(
        &self,
        events: Source,
        handler: Handler,
    ) where
        E: crate::sync::DispatchEvent + defra_core::thread_bounds::MaybeSend + 'static,
        Source: crate::sync::DispatchSource<E>,
        Handler: RunEventDispatcherCallback<E, HandlerFuture>
            + Clone
            + defra_core::thread_bounds::MaybeSend
            + 'static,
        HandlerFuture:
            std::future::Future<Output = ()> + defra_core::thread_bounds::MaybeSend + 'static,
    {
        crate::sync::event_dispatcher::run_event_dispatcher(
            events,
            self.network().edge().clone(),
            Arc::clone(&self.runtime.dispatch_diagnostics),
            handler,
        )
        .await;
    }

    /// Maximum completion events the event dispatcher runs at once (at least one).
    pub fn completion_capacity(&self) -> usize {
        self.runtime.dispatch_diagnostics.completion_capacity()
    }

    /// Install the KMS pubsub transport. First-call-wins (OnceCell semantics);
    /// subsequent calls are silently discarded.
    #[cfg(feature = "kms")]
    pub fn install_kms_transport(&self, transport: Arc<crate::kms::PubsubKeyTransport>) {
        let _ = self.kms_transport.set(transport);
    }

    /// Point-in-time snapshot of sync resource state for diagnostics (#1099).
    pub async fn sync_status(&self) -> SyncStatus {
        let diagnostics = self.manager.diagnostics().snapshot();
        let (
            non_authoritative_broadcast_tasks,
            non_authoritative_broadcast_high_water,
            non_authoritative_broadcast_rejected_total,
        ) = self.runtime.shutdown.non_authoritative_broadcast_stats();
        let mut push_backlog = self.runtime.push_backlog.snapshot().await;
        push_backlog.replays_refused_unsigned =
            self.runtime.selective_car_access.replays_refused_unsigned();
        let inbound_budget = self.transport().inbound_budget().await.unwrap_or_default();
        let disconnect_gate = self.transport().disconnect_gate().await.ok().flatten();
        let peer_fetches = self.transport().fetch_stats().await.unwrap_or_default();
        // An idle node still reports hints that aged out, without waiting for
        // the next park or take to prune them.
        self.access.parked_hints.evict_expired();
        let push_updates_coalesced_total = push_backlog.coalesced_total;
        let estimates = self.manager.pending_dag_estimates();
        SyncStatus {
            push_backlog,
            failure_recorder: self.runtime.failure_recorder.snapshot(),
            broadcast_coalesced_total: self.runtime.broadcast_coalescer.coalesced(),
            push_updates_coalesced_total,
            gossip_direction_filtered_total: self
                .access
                .gossip_direction_filtered
                .load(Ordering::Relaxed),
            gossip_unfollowed_dropped_total: self
                .access
                .gossip_unfollowed_dropped
                .load(Ordering::Relaxed),
            gossip_hints_parked_total: self.access.parked_hints.parked_total(),
            gossip_hints_replayed_total: self.access.parked_hints.replayed_total(),
            gossip_hints_evicted_total: self.access.parked_hints.evicted_total(),
            gossip_hints_oversized_total: self.access.parked_hints.oversized_total(),
            doc_sync_continuations_dropped_total: diagnostics.doc_sync_continuations_dropped,
            doc_sync_requests_evicted_total: diagnostics.doc_sync_requests_evicted,
            pending_dags: self.manager.pending_dag_count(),
            pending_dag_capacity: self.manager.max_pending_dags(),
            pending_dag_high_water: diagnostics.pending_dag_high_water,
            persisted_pending_dags: self.manager.persisted_pending_count(),
            persisted_pending_dag_capacity: self.manager.persisted_pending_capacity(),
            persisted_pending_dag_high_water: diagnostics.persisted_pending_dag_high_water,
            pending_resync_in_flight: self.manager.pending_resync_in_flight(),
            retained_background_tasks: self.runtime.shutdown.retained_task_count(),
            request_dispatch: self.runtime.dispatch_diagnostics.snapshot(),
            inbound_budget,
            disconnect_gate,
            peer_fetches,
            pending_dag_fetch_slots: self.runtime.shutdown.pending_dag_fetch_slots(),
            non_authoritative_broadcast_tasks,
            non_authoritative_broadcast_high_water,
            non_authoritative_broadcast_waiting: self.runtime.broadcast_room.waiting(),
            non_authoritative_broadcast_waits_total: self.runtime.broadcast_room.waits(),
            non_authoritative_broadcast_rejected_total,
            missing_link_retries: diagnostics.missing_link_retries,
            missing_link_walks: diagnostics.missing_link_walks,
            car_requested_cids: diagnostics.car_requested_cids,
            car_present_cids: diagnostics.car_present_cids,
            car_served_cids: diagnostics.car_served_cids,
            car_filtered_cids: diagnostics.car_filtered_cids,
            car_served_bytes: diagnostics.car_served_bytes,
            car_received_already_held: diagnostics.car_received_already_held,
            car_served_per_requested: served_per_requested(
                diagnostics.car_served_cids,
                diagnostics.car_requested_cids,
            ),
            provider_rotations: diagnostics.provider_rotations,
            provider_demotions_total: diagnostics.provider_demotions,
            provider_cooldown_skips_total: diagnostics.provider_cooldown_skips,
            pending_dag_resolved: diagnostics.pending_dag_resolved,
            pending_dag_registered: diagnostics.pending_dag_registered,
            pending_dag_expired: diagnostics.pending_dag_expired,
            single_flight_suppressed: diagnostics.single_flight_suppressed,
            already_merged_fast_path: diagnostics.already_merged_fast_path,
            pending_dag_capacity_shed: diagnostics.pending_dag_capacity_shed,
            pending_dag_lookup_inconclusive: diagnostics.pending_dag_lookup_inconclusive,
            gossip_heads_deferred: diagnostics.gossip_heads_deferred,
            gossip_heads_shed: diagnostics.gossip_heads_shed,
            unsigned_documents_refused: diagnostics.unsigned_documents_refused,
            pending_dag_retry_dispatched: diagnostics.pending_dag_retry_dispatched,
            pending_dag_retry_suppressed: diagnostics.pending_dag_retry_suppressed,
            pending_dag_fetch_deferred_unavailable: diagnostics
                .pending_dag_fetch_deferred_unavailable,
            dag_fetch_doc_waits: diagnostics.dag_fetch_doc_waits,
            dag_fetch_doc_claims_full: diagnostics.dag_fetch_doc_claims_full,
            dag_fetch_doc_completed_cleared: diagnostics.dag_fetch_doc_completed_cleared,
            dag_fetch_have_walk_capped: diagnostics.dag_fetch_have_walk_capped,
            pending_dag_fetch_deferred_contention: diagnostics
                .pending_dag_fetch_deferred_contention,
            pending_dag_fetch_deferred_busy: diagnostics.pending_dag_fetch_deferred_busy,
            car_busy_responses: diagnostics.car_busy_responses,
            provider_busy_rotations: diagnostics.provider_busy_rotations,
            pending_dag_fetch_exhausted: diagnostics.pending_dag_fetch_exhausted,
            pending_dag_terminal_merged: diagnostics.pending_dag_terminal_merged,
            next_pending_retry_in_ms: self.manager.next_pending_retry_in_ms(),
            pending_dag_terminal_quarantined: diagnostics.pending_dag_terminal_quarantined,
            quarantined_pending_dags: self.manager.quarantined_pending_count(),
            peers: self.access.peer_state.summaries(),
            pending_dag_attempt_ewma_median_ms: estimates.attempt_ewma_median_ms,
            pending_dag_attempt_ewma_max_ms: estimates.attempt_ewma_max_ms,
            pending_dag_no_progress_median_ppm: estimates.no_progress_median_ppm,
            pending_dag_tie_reorders: diagnostics.pending_dag_tie_reorders,
            receive_gate_refusals: diagnostics.receive_gate_refusals,
            pending_dag_peer_occupancy: estimates.peer_occupancy,
            broadcast_announced_total: diagnostics.broadcast_announced_total,
            broadcast_failed_total: diagnostics.broadcast_failed_total,
        }
    }

    /// Counts one committed write's gossip broadcast in `sync_status`.
    pub fn record_broadcast_outcome(&self, failed: bool) {
        self.manager.diagnostics().record_broadcast_outcome(failed);
    }

    /// Install the durable pending-DAG store (#1099). First-call-wins.
    /// Hydrates the durable-cap accounting before returning.
    pub async fn install_pending_dag_store(
        &self,
        store: Arc<dyn crate::sync::pending_store::PendingDagStorage>,
    ) {
        self.manager.install_pending_dag_store(store).await;
    }

    /// Reconcile persisted pending-DAG registrations after restart. Incomplete
    /// roots are restored as immediately due; the receiver retry clock remains
    /// the sole owner that claims and dispatches their fetches. Returns the
    /// restored count.
    pub async fn restore_pending_dags(&self) -> usize {
        self.manager.resync_persisted_pending_dags().await
    }

    /// Periodic bounded drain for durable pending-DAG registrations: sweeps
    /// at `interval` until shutdown, so records skipped at capacity (or whose
    /// in-memory entries TTL-expired) are re-driven even when no peer
    /// reconnects and the node never restarts. A steady-state tick checks
    /// quarantine retention but skips scanning live records between full
    /// sweeps. A durable-only record (a refused gossip head, #2489) also
    /// wakes it as soon as a slot frees.
    /// Run from a spawned task.
    pub async fn run_pending_dag_resync(&self, interval: Duration) {
        loop {
            if self.runtime.shutdown.is_shutting_down() {
                return;
            }
            futures::select! {
                _ = self.runtime.shutdown.cancelled().fuse() => return,
                _ = self.manager.resync_persisted_pending_dags().fuse() => {}
            }
            futures::select! {
                _ = crate::rt::time::sleep(interval).fuse() => {}
                _ = self.manager.durable_only_ready().fuse() => {}
                _ = self.runtime.shutdown.cancelled().fuse() => return,
            }
        }
    }

    /// The receiver's sole re-arm loop (#1116 stage 2): wake on newly eligible
    /// work or each `interval`, claiming only what the bounded owner can accept.
    /// Registration, partial progress, reconnect, and restart only make roots
    /// due; none of them emits `DagNeedsFetch` independently.
    /// Returns an invalid-configuration error for a zero interval, including
    /// after shutdown. A valid clock returns successfully when shutdown begins.
    pub async fn run_pending_dag_retry_clock(
        &self,
        interval: Duration,
    ) -> crate::error::Result<()> {
        if interval.is_zero() {
            return Err(crate::error::Error::InvalidConfig(
                "pending-DAG retry interval must be greater than zero".into(),
            ));
        }
        let mut retry_tick = crate::rt::time::interval(interval);
        retry_tick.set_missed_tick_behavior(crate::rt::time::MissedTickBehavior::Skip);
        loop {
            if self.runtime.shutdown.is_shutting_down() {
                return Ok(());
            }
            futures::select! {
                _ = retry_tick.tick().fuse() => {}
                _ = self.manager.pending_dag_ready().fuse() => {}
                _ = self.runtime.shutdown.inner.pending_dag_capacity_released.notified().fuse() => {}
                _ = self.runtime.shutdown.cancelled().fuse() => return Ok(()),
            }
            self.dispatch_due_pending_dag_fetches(crate::rt::time::Instant::now());
        }
    }

    /// Each dispatch takes the clock's own lane into the merge loop, which
    /// has room for one per fetch slot and which the merge loop empties
    /// before its channel of merge work: a dispatch never competes with the
    /// senders waiting for room in that channel.
    fn dispatch_due_pending_dag_fetches(&self, now: crate::rt::time::Instant) -> usize {
        let due = self.manager.due_pending_dag_retries(now);
        let mut available = self.runtime.shutdown.available_pending_dag_fetch_slots();
        let mut count = 0;
        for (root_cid, dag) in due {
            if available == 0 || !self.manager.can_dispatch() {
                break;
            }
            // A slot given to a root whose peer has no permit free would sit
            // idle while its fetch waited, with other peers' roots behind it.
            let peer_permit = match dag.source_peer.as_deref() {
                Some(source_peer) if !dag.merge_continuation => {
                    match self.runtime.dag_fetch_limiter.try_reserve_peer(source_peer) {
                        Some(permit) => DagFetchPeerPermit::new(permit),
                        None => continue,
                    }
                }
                _ => DagFetchPeerPermit::default(),
            };
            if !self.runtime.shutdown.reserve_pending_dag_fetch(
                root_cid,
                dag.source_peer.as_deref(),
                (!dag.doc_id.is_empty()).then_some(dag.doc_id.as_str()),
            ) {
                continue;
            }
            available -= 1;

            if !self.manager.try_claim_pending_dag_dispatch(&root_cid, now) {
                self.runtime
                    .shutdown
                    .release_pending_dag_fetch_reservation(&root_cid);
                available += 1;
                continue;
            }

            if dag.dispatches > 0 {
                crate::model_trace!(BecomeDue {
                    head: root_cid.to_string(),
                });
            }
            crate::model_trace!(Schedule {
                doc: &dag.doc_id,
                head: root_cid.to_string(),
                mode: if self.runtime.dag_fetch_limiter.has_global_permit() {
                    crate::model_trace::SlotMode::Run
                } else {
                    crate::model_trace::SlotMode::Wait
                },
            });
            if !self
                .manager
                .dispatch(self.pending_dag_dispatch(root_cid, &dag, peer_permit))
            {
                self.runtime
                    .shutdown
                    .release_pending_dag_fetch_reservation(&root_cid);
                break;
            }
            count += 1;
        }
        count
    }

    #[cfg(test)]
    pub(crate) fn dispatch_due_pending_dag_fetches_for_test(
        &self,
        now: crate::rt::time::Instant,
    ) -> usize {
        self.dispatch_due_pending_dag_fetches(now)
    }

    /// Build the provider list for a fetch dispatch from positive per-CID
    /// availability evidence plus the authenticated DAG origin. A newly
    /// connected or root-only peer may expedite the receiver clock, but it
    /// must not become a linked-DAG provider merely by doing so (#1512).
    fn pending_dag_dispatch(
        &self,
        root_cid: Cid,
        dag: &PendingDag,
        peer_permit: DagFetchPeerPermit,
    ) -> crate::sync::SyncEvent {
        if dag.merge_continuation {
            return crate::sync::SyncEvent::DagReady {
                root_cid,
                doc_id: dag.doc_id.clone(),
                collection_id: dag.collection_id.clone(),
                creator: dag.creator.clone(),
                sender_peer: dag.source_peer.clone(),
                is_explicit_replicator: dag.is_explicit_replicator,
                explicit_replay_authorization: dag.explicit_replay_authorization.clone(),
            };
        }
        let missing: Vec<_> = dag.missing.iter().copied().collect();
        let mut providers = self.manager.get_providers_for_cids(&missing);
        if let Some(source_peer) = dag.source_peer.clone() {
            if !providers.contains(&source_peer) {
                providers.push(source_peer);
            }
        }
        for provider in dag
            .alternate_providers
            .iter()
            .take(crate::sync::pending_store::MAX_PENDING_DAG_ALTERNATE_PROVIDERS)
        {
            if !providers.contains(provider) {
                providers.push(provider.clone());
            }
        }
        tracing::debug!(
            root_cid = %root_cid,
            missing_count = missing.len(),
            fetch_failures = dag.fetch_failures,
            "Dispatching pending DAG fetch"
        );
        crate::sync::SyncEvent::DagNeedsFetch {
            root_cid,
            missing,
            providers,
            doc_id: dag.doc_id.clone(),
            collection_id: dag.collection_id.clone(),
            creator: dag.creator.clone(),
            sender_peer: dag.source_peer.clone(),
            is_explicit_replicator: dag.is_explicit_replicator,
            explicit_replay_authorization: dag.explicit_replay_authorization.clone(),
            peer_permit,
        }
    }

    #[cfg(test)]
    fn dispatch_pending_dag_fetch_for_test(&self, root_cid: Cid, dag: &PendingDag) {
        assert!(
            self.manager
                .dispatch(self.pending_dag_dispatch(root_cid, dag, Default::default())),
            "the dispatch lane must have room"
        );
    }

    pub fn shutdown_handle(&self) -> SyncShutdownHandle {
        self.runtime.shutdown.clone()
    }

    pub async fn shutdown(&self) {
        self.runtime.dag_fetch_limiter.close();
        self.runtime.push_backlog.close();
        self.runtime.shutdown.shutdown().await;
    }

    /// Runs the coordinator's network work (its background tasks, the
    /// broadcasts writes hand it, retry sleeps) on `network`. Set once, by the
    /// node that owns the coordinator; later calls change nothing.
    pub fn use_network(&self, _network: crate::network::Network) {
        // The network is fixed at construction; the gossip lane is a fixed
        // coordinator task, so it starts here rather than on the first write.
        // Starting is idempotent.
        self.runtime.broadcast_room.start(&self.runtime.shutdown);
    }

    /// Where the coordinator's network work runs.
    pub fn network(&self) -> crate::network::Network {
        self.runtime.shutdown.network()
    }

    /// Spawn work owned by this coordinator so shutdown can drain or cancel it.
    pub fn spawn_background_task<F>(&self, task_name: &'static str, future: F)
    where
        F: std::future::Future<Output = ()> + MaybeSend + 'static,
    {
        self.spawn_background_task_boxed(task_name, Box::pin(future));
    }

    #[inline(never)]
    fn spawn_background_task_boxed(
        &self,
        task_name: &'static str,
        future: MaybeBoxFuture<'static, ()>,
    ) {
        if !self.runtime.shutdown.spawn_task_boxed(future) {
            tracing::debug!(task = task_name, "Skipping background task during shutdown");
        }
    }

    /// Waits until a new write's gossip finds room in the pending budget,
    /// until nothing was published for a whole wait deadline, or until the
    /// coordinator shuts down. A write waits here before it is saved, so a
    /// client that stops waiting is right that its write did not happen
    /// (#4804).
    pub async fn room_to_announce(&self) {
        if self.runtime.shutdown.is_shutting_down() {
            return;
        }
        self.runtime
            .broadcast_room
            .wait_for_room(&self.runtime.shutdown, self.runtime.broadcast_wait_deadline)
            .await;
    }

    /// Run a saved write's gossip/artifact work on the lane, holding `bytes` of the
    /// pending-gossip budget until it finishes. Never waits: the write waited
    /// in [`Self::room_to_announce`] before it was saved. Its publishes take
    /// a slot only after the coalescing window. When the budget is full and
    /// publishing is stuck the work is dropped, counted and logged, and `Err`
    /// tells the caller to report it.
    pub fn spawn_non_authoritative_broadcast_task<F>(
        &self,
        task_name: &'static str,
        bytes: usize,
        future: F,
    ) -> crate::Result<()>
    where
        F: std::future::Future<Output = ()> + MaybeSend + 'static,
    {
        self.spawn_non_authoritative_broadcast_task_boxed(task_name, bytes, Box::pin(future))
    }

    #[inline(never)]
    fn spawn_non_authoritative_broadcast_task_boxed(
        &self,
        task_name: &'static str,
        bytes: usize,
        future: MaybeBoxFuture<'static, ()>,
    ) -> crate::Result<()> {
        if self.runtime.shutdown.is_shutting_down() {
            tracing::debug!(
                task = task_name,
                "Skipping background broadcast during shutdown"
            );
            return Ok(());
        }
        let Some(room) = self.runtime.broadcast_room.take(bytes) else {
            self.runtime.shutdown.count_broadcast_rejected();
            if let Some(suppressed) = self
                .admit_broadcast_failure_log(true, failure_gate::BROADCAST_FAILURE_SUMMARY_WINDOW)
            {
                tracing::warn!(
                    task = task_name,
                    bytes,
                    in_use = self.runtime.broadcast_room.in_use(),
                    suppressed,
                    window_secs = failure_gate::BROADCAST_FAILURE_SUMMARY_WINDOW.as_secs(),
                    "Pending gossip is full and nothing is being published; a saved write's gossip was dropped"
                );
            } else {
                tracing::debug!(
                    task = task_name,
                    bytes,
                    in_use = self.runtime.broadcast_room.in_use(),
                    "Pending gossip is full and nothing is being published; a saved write's gossip was dropped (suppressed into rate-limited summary)"
                );
            }
            return Err(crate::network::Elapsed.into());
        };
        self.runtime
            .broadcast_room
            .run(&self.runtime.shutdown, future, room);
        Ok(())
    }

    /// A publish slot for one coalesced broadcast, waiting for one to free;
    /// `None`, which is counted and reported to the caller's rate-limited
    /// failure summary, only when nothing was published for a whole wait
    /// deadline.
    pub(super) async fn publish_slot(&self) -> Option<regolith::sync::OwnedSemaphorePermit> {
        let deadline = self.runtime.broadcast_wait_deadline;
        let slot = self
            .runtime
            .shutdown
            .acquire_non_authoritative_broadcast_slot(&self.runtime.broadcast_room, deadline)
            .await;
        if slot.is_none() {
            tracing::debug!(
                limit = NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT,
                deadline_ms = deadline.as_millis() as u64,
                "Nothing was published for the wait deadline; a saved write's gossip was dropped"
            );
        }
        slot
    }

    /// Like `spawn_non_authoritative_broadcast_task`, but a full pool runs the
    /// future inline instead of dropping it. For work that no durable marker
    /// would replay if it were shed, such as an SE artifact push after a merge.
    pub async fn spawn_or_run_non_authoritative_broadcast<F>(
        &self,
        task_name: &'static str,
        future: F,
    ) where
        F: std::future::Future<Output = ()> + MaybeSend + 'static,
    {
        self.spawn_or_run_non_authoritative_broadcast_boxed(task_name, Box::pin(future))
            .await;
    }

    #[inline(never)]
    async fn spawn_or_run_non_authoritative_broadcast_boxed(
        &self,
        task_name: &'static str,
        future: MaybeBoxFuture<'static, ()>,
    ) {
        if self.runtime.shutdown.is_shutting_down() {
            tracing::debug!(
                task = task_name,
                "Skipping background broadcast during shutdown"
            );
            return;
        }
        match self
            .runtime
            .shutdown
            .try_acquire_non_authoritative_broadcast_slot()
        {
            Some(permit) => {
                self.runtime.shutdown.spawn_task_boxed(Box::pin(async move {
                    future.await;
                    drop(permit);
                }));
            }
            None => {
                tracing::warn!(
                    task = task_name,
                    limit = NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT,
                    "Non-authoritative background broadcast pool full; running inline"
                );
                // Inline means on the network: a pool worker hands it over.
                let _ = self.runtime.shutdown.network().hand_off_unit(future).await;
            }
        }
    }

    pub(crate) fn spawn_pending_dag_fetch_task<F>(
        &self,
        root_cid: Cid,
        source_peer: Option<&str>,
        task_name: &'static str,
        future: F,
    ) -> bool
    where
        F: std::future::Future<Output = ()> + MaybeSend + 'static,
    {
        self.spawn_pending_dag_fetch_task_boxed(root_cid, source_peer, task_name, Box::pin(future))
    }

    #[inline(never)]
    fn spawn_pending_dag_fetch_task_boxed(
        &self,
        root_cid: Cid,
        source_peer: Option<&str>,
        task_name: &'static str,
        future: MaybeBoxFuture<'static, ()>,
    ) -> bool {
        if self
            .runtime
            .shutdown
            .spawn_pending_dag_fetch(root_cid, source_peer, future)
            .is_some()
        {
            true
        } else {
            self.runtime
                .shutdown
                .release_pending_dag_fetch_reservation(&root_cid);
            self.manager
                .diagnostics()
                .record_pending_dag_retry_suppressed();
            tracing::debug!(
                task = task_name,
                root_cid = %root_cid,
                "Suppressing duplicate pending-DAG fetch task"
            );
            false
        }
    }

    pub(crate) fn release_pending_dag_fetch_reservation(&self, root_cid: &Cid) {
        self.runtime
            .shutdown
            .release_pending_dag_fetch_reservation(root_cid);
    }

    /// The weak registry entry keeps a continuation bounded while queued or
    /// merging. Dropping the owner releases it even if the merge is cancelled.
    /// Nested single-event handlers cannot take ownership twice.
    pub(crate) fn pending_dag_merge_guard(
        &self,
        root_cid: Cid,
    ) -> Option<Arc<PendingDagWorkOwner>> {
        self.runtime.shutdown.claim_pending_dag_merge(root_cid)
    }

    #[cfg(test)]
    pub(crate) fn pending_dag_work_count(&self) -> usize {
        self.runtime.shutdown.pending_dag_fetch_count()
    }

    /// Waits until no pending-DAG work holds a slot. A fetch task sends its
    /// `DagReady` before it records its attempt and drops its owner, so the
    /// merge of that event can finish while the task still holds the slot.
    /// Every owner's release signals `pending_dag_capacity_released`, which
    /// keeps a permit for a release that lands before the wait.
    ///
    /// Panics if a slot is still held after `PENDING_DAG_RELEASE_LIMIT`: a
    /// leaked owner, or a wake-up another waiter on the notifier took. The
    /// wait and its deadline run on the edge's real clock. The caller only
    /// awaits a oneshot: a timer on a paused test runtime would let that
    /// clock auto-advance to it and move the test's own deadlines.
    #[cfg(test)]
    pub(crate) async fn pending_dag_work_released(&self) {
        const PENDING_DAG_RELEASE_LIMIT: Duration = Duration::from_secs(5);
        let shutdown = self.runtime.shutdown.clone();
        let edge = self.network().edge().clone();
        let (done, outcome) = futures::channel::oneshot::channel();
        self.network().spawn(async move {
            let wait = async {
                while shutdown.pending_dag_fetch_count() != 0 {
                    shutdown
                        .inner
                        .pending_dag_capacity_released
                        .notified()
                        .await;
                }
            };
            let released = edge.timeout(PENDING_DAG_RELEASE_LIMIT, wait).await.is_ok();
            let _ = done.send(released);
        });
        let released = outcome.await.expect("the edge runs the release wait");
        assert!(
            released,
            "pending-DAG slot not released: {} held",
            self.pending_dag_work_count()
        );
    }

    #[cfg(test)]
    pub(crate) fn pending_dag_count(&self) -> usize {
        self.manager.pending_dag_count()
    }
}

pub trait RunEventDispatcherCallback<E, HandlerFuture>:
    Fn(E, crate::sync::DispatchAdmission) -> HandlerFuture
where
    E: crate::sync::DispatchEvent + defra_core::thread_bounds::MaybeSend + 'static,
    HandlerFuture:
        std::future::Future<Output = ()> + defra_core::thread_bounds::MaybeSend + 'static,
{
}

impl<CallbackImplementation, E, HandlerFuture> RunEventDispatcherCallback<E, HandlerFuture>
    for CallbackImplementation
where
    E: crate::sync::DispatchEvent + defra_core::thread_bounds::MaybeSend + 'static,
    HandlerFuture:
        std::future::Future<Output = ()> + defra_core::thread_bounds::MaybeSend + 'static,
    CallbackImplementation: Fn(E, crate::sync::DispatchAdmission) -> HandlerFuture + ?Sized,
{
}

#[cfg(test)]
pub(crate) mod access_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "replicators_tests.rs"]
mod replicators_tests;

#[cfg(test)]
mod broadcast_pool_tests;

#[cfg(test)]
#[path = "../../../tests/coordinator/shutdown.rs"]
mod shutdown_completion_tests;

#[cfg(test)]
mod dag_fetch_limiter_tests {
    use super::DagFetchLimiter;
    use crate::transport::PeerId;
    use std::time::Duration;

    #[test]
    fn a_root_is_claimed_by_one_fetch_until_it_ends() {
        let limiter = DagFetchLimiter::new(4);
        let root = cid::Cid::default();
        let other = cid::Cid::new_v1(0x71, cid::multihash::Multihash::default());

        let claim = limiter.claim_root(root, Vec::new()).expect("first claim");
        assert!(
            limiter.claim_root(root, Vec::new()).is_none(),
            "a second reply must not fetch"
        );
        assert!(
            limiter.claim_root(other, Vec::new()).is_some(),
            "other roots are independent"
        );

        drop(claim);
        assert!(
            limiter.claim_root(root, Vec::new()).is_some(),
            "the next reply fetches once the first fetch ends, failed or not"
        );
    }

    #[test]
    fn a_trusted_reply_never_waits_behind_a_fetch_without_its_trust() {
        let limiter = DagFetchLimiter::new(4);
        let root = cid::Cid::default();
        let trusted = || vec!["users".to_string(), "posts".to_string()];

        let _plain = limiter.claim_root(root, Vec::new()).expect("plain claim");
        let replicator = limiter
            .claim_root(root, trusted())
            .expect("a replicator's reply must fetch under its own trust");
        assert!(
            limiter
                .claim_root(root, vec!["posts".into(), "users".into()])
                .is_none(),
            "a reply with the same trust waits behind the running fetch"
        );
        assert!(
            limiter.claim_root(root, vec!["users".into()]).is_some(),
            "a reply trusted for other collections fetches under that trust"
        );

        drop(replicator);
        assert!(limiter.claim_root(root, trusted()).is_some());
    }

    #[nuclei::test(threads = 0)]
    async fn single_peer_cannot_hold_every_global_permit() {
        let limiter = DagFetchLimiter::new(4);
        let flooder = PeerId::new("flooder".to_string());
        let legitimate = PeerId::new("legitimate".to_string());

        let mut flooder_permits = Vec::new();
        for _ in 0..3 {
            flooder_permits.push(
                limiter
                    .acquire(&flooder, None)
                    .await
                    .expect("flooder permit"),
            );
        }

        assert!(
            crate::rt::time::timeout(Duration::from_millis(20), limiter.acquire(&flooder, None))
                .await
                .is_err(),
            "one peer should be capped below the global limit"
        );

        let legitimate_permit = crate::rt::time::timeout(
            Duration::from_millis(20),
            limiter.acquire(&legitimate, None),
        )
        .await
        .expect("legitimate peer should get reserved capacity")
        .expect("limiter open");

        drop(legitimate_permit);
        drop(flooder_permits);
    }

    #[nuclei::test(threads = 0)]
    async fn closing_ends_waiting_and_later_acquires() {
        let limiter = DagFetchLimiter::new(1);
        let peer = PeerId::new("peer".to_string());
        let held = limiter.acquire(&peer, None).await.expect("first permit");
        let waiting = {
            let limiter = limiter.clone();
            let peer = peer.clone();
            crate::rt::spawn(async move { limiter.acquire(&peer, None).await.is_none() })
        };
        crate::rt::yield_now().await;

        limiter.close();
        assert!(
            waiting.join().await.unwrap(),
            "a waiting acquire ends at close"
        );
        drop(held);
        assert!(
            limiter.acquire(&peer, None).await.is_none(),
            "an acquire after close fails even with permits free"
        );
    }
}

#[cfg(test)]
mod shutdown_tests {
    use super::broadcast::tests::TestTransport;
    use super::{
        SyncCoordinator, SyncShutdownHandle, BACKGROUND_TASK_SHUTDOWN_TIMEOUT,
        NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT,
    };
    use crate::network::test_network;
    use cid::Cid;
    use futures::FutureExt;
    use multihash_codetable::{Code, MultihashDigest};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    struct BlockingResyncStore {
        load_calls: std::sync::atomic::AtomicUsize,
        resync_entered: crate::rt::Notify,
    }

    impl BlockingResyncStore {
        fn new() -> Self {
            Self {
                load_calls: std::sync::atomic::AtomicUsize::new(0),
                resync_entered: crate::rt::Notify::new(),
            }
        }
    }

    /// Its first sweep, at install, finds nothing; every later one waits.
    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl crate::sync::pending_store::PendingDagStorage for BlockingResyncStore {
        async fn register(
            &self,
            _registration: crate::sync::pending_store::Registration<'_>,
            _view: &Arc<crate::sync::pending_store::PersistedView>,
        ) -> crate::Result<crate::sync::pending_store::Admission> {
            unreachable!()
        }

        async fn remove(
            &self,
            _root_cid: &Cid,
            _view: &Arc<crate::sync::pending_store::PersistedView>,
        ) -> crate::Result<bool> {
            unreachable!()
        }

        async fn quarantine(
            &self,
            _root_cid: &Cid,
            _entry: &crate::sync::pending_store::PersistedQuarantinedDag,
            _view: &Arc<crate::sync::pending_store::PersistedView>,
        ) -> crate::Result<bool> {
            unreachable!()
        }

        async fn sweep(
            &self,
            _view: &Arc<crate::sync::pending_store::PersistedView>,
        ) -> crate::Result<Vec<(Cid, crate::sync::pending_store::PersistedPendingDag)>> {
            if self.load_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return Ok(Vec::new());
            }
            self.resync_entered.notify_one();
            std::future::pending().await
        }

        async fn put(
            &self,
            _root_cid: &Cid,
            _record: &crate::sync::pending_store::PersistedPendingDag,
        ) -> crate::Result<()> {
            unreachable!()
        }

        async fn load_all(
            &self,
        ) -> crate::Result<Vec<(Cid, crate::sync::pending_store::PersistedPendingDag)>> {
            unreachable!()
        }

        async fn expire_quarantined(
            &self,
            _now_unix_secs: u64,
            _view: &Arc<crate::sync::pending_store::PersistedView>,
        ) -> crate::error::Result<usize> {
            Ok(0)
        }

        async fn is_quarantined(&self, _root_cid: &Cid) -> crate::Result<bool> {
            unreachable!()
        }

        async fn restorable(
            &self,
            _: &Cid,
        ) -> crate::Result<Option<crate::sync::pending_store::PersistedPendingDag>> {
            Ok(None)
        }

        async fn quarantined_count(&self) -> crate::Result<usize> {
            Ok(0)
        }

        async fn load_quarantined(
            &self,
        ) -> crate::Result<Vec<(Cid, crate::sync::pending_store::PersistedQuarantinedDag)>>
        {
            Ok(Vec::new())
        }

        async fn remove_quarantined(
            &self,
            _root_cid: &Cid,
            _view: &Arc<crate::sync::pending_store::PersistedView>,
        ) -> crate::Result<()> {
            unreachable!()
        }
    }

    #[nuclei::test(threads = 0)]
    async fn shutdown_waits_for_in_flight_background_task_completion() {
        let shutdown = SyncShutdownHandle::new(4, test_network());
        let completed = Arc::new(AtomicBool::new(false));
        let completed_for_task = Arc::clone(&completed);

        shutdown.spawn_task(async move {
            crate::rt::time::sleep(Duration::from_millis(50)).await;
            completed_for_task.store(true, Ordering::SeqCst);
        });

        shutdown.shutdown().await;

        assert!(
            completed.load(Ordering::SeqCst),
            "shutdown should allow in-flight background tasks to finish"
        );
    }

    #[test]
    fn non_authoritative_broadcast_slots_are_bounded_and_observable() {
        let shutdown = SyncShutdownHandle::new(4, test_network());
        let mut permits = Vec::new();
        for _ in 0..NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT {
            permits.push(
                shutdown
                    .try_acquire_non_authoritative_broadcast_slot()
                    .expect("slot within limit"),
            );
        }
        assert!(
            shutdown
                .try_acquire_non_authoritative_broadcast_slot()
                .is_none(),
            "overflow must be actionable instead of allocating another task"
        );
        assert_eq!(
            shutdown.non_authoritative_broadcast_stats(),
            (
                NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT,
                NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT,
                1,
            )
        );
        drop(permits);
        assert_eq!(shutdown.non_authoritative_broadcast_stats().0, 0);
    }

    /// #1099: completed handles must not accumulate for the process lifetime.
    #[nuclei::test(threads = 0)]
    async fn spawn_task_prunes_finished_handles() {
        let shutdown = SyncShutdownHandle::new(4, test_network());
        let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for _ in 0..50 {
            let completed = Arc::clone(&completed);
            shutdown.spawn_task(async move {
                completed.fetch_add(1, Ordering::SeqCst);
            });
        }

        let deadline = crate::rt::time::Instant::now() + Duration::from_secs(2);
        while completed.load(Ordering::SeqCst) < 50 {
            assert!(crate::rt::time::Instant::now() < deadline);
            crate::rt::time::sleep(Duration::from_millis(5)).await;
        }

        shutdown.spawn_task(async {
            crate::rt::time::sleep(Duration::from_secs(5)).await;
        });

        assert!(
            shutdown.retained_task_count() <= 2,
            "finished handles must be pruned on registration, retained {}",
            shutdown.retained_task_count()
        );
        shutdown.shutdown().await;
    }

    /// A retry-clock tick must not retain another multi-minute poll fetch for
    /// a root whose previous fetch is still alive (#1159 production soak).
    #[nuclei::test(threads = 0)]
    async fn pending_dag_fetches_are_single_flight_per_root() {
        let shutdown = SyncShutdownHandle::new(4, test_network());
        let root = Cid::new_v1(0x55, Code::Sha2_256.digest(b"pending-root"));
        let first_release = Arc::new(crate::rt::Notify::new());
        let first_release_for_task = Arc::clone(&first_release);

        assert!(shutdown
            .spawn_pending_dag_fetch(
                root,
                None,
                Box::pin(async move {
                    first_release_for_task.notified().await;
                }),
            )
            .is_some());
        assert!(
            shutdown
                .spawn_pending_dag_fetch(root, None, Box::pin(async {}))
                .is_none(),
            "a live fetch must suppress a second task for the same root"
        );
        assert_eq!(shutdown.retained_task_count(), 1);

        first_release.notify_one();
        let deadline = crate::rt::time::Instant::now() + Duration::from_secs(2);
        while shutdown.retained_task_count() != 0 {
            assert!(crate::rt::time::Instant::now() < deadline);
            crate::rt::yield_now().await;
        }

        assert!(
            shutdown
                .spawn_pending_dag_fetch(root, None, Box::pin(async {}))
                .is_some(),
            "the root must become eligible after its prior fetch finishes"
        );
        shutdown.shutdown().await;
    }

    /// #3469: a pending-DAG fetch registers its handle too, so it must retire
    /// finished ones, or a receiving node keeps one handle per fetch.
    #[nuclei::test(threads = 0)]
    async fn pending_dag_fetches_retire_finished_handles() {
        let shutdown = SyncShutdownHandle::new(4, test_network());
        let active_root = Cid::new_v1(0x55, Code::Sha2_256.digest(b"active-root"));
        let active = shutdown
            .spawn_pending_dag_fetch(active_root, None, Box::pin(std::future::pending()))
            .expect("the long-running fetch is admitted");
        let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for index in 0..50u32 {
            let root = Cid::new_v1(0x55, Code::Sha2_256.digest(&index.to_be_bytes()));
            let completed_by_task = Arc::clone(&completed);
            let abort = shutdown
                .spawn_pending_dag_fetch(
                    root,
                    None,
                    Box::pin(async move {
                        completed_by_task.fetch_add(1, Ordering::SeqCst);
                    }),
                )
                .expect("the fetch is admitted");
            let deadline = crate::rt::time::Instant::now() + Duration::from_secs(2);
            while !abort.is_finished() {
                assert!(crate::rt::time::Instant::now() < deadline);
                crate::rt::yield_now().await;
            }
        }

        assert_eq!(completed.load(Ordering::SeqCst), 50);
        let root = Cid::new_v1(0x55, Code::Sha2_256.digest(b"last-root"));
        assert!(shutdown
            .spawn_pending_dag_fetch(root, None, Box::pin(std::future::pending()))
            .is_some());

        assert_eq!(shutdown.inner.background_tasks.len(), 2);
        assert!(!active.is_finished(), "pruning stopped a live fetch");
        assert!(shutdown
            .spawn_pending_dag_fetch(active_root, None, Box::pin(async {}))
            .is_none());
        shutdown.shutdown().await;
        assert!(
            active.is_finished(),
            "shutdown returned before the live fetch stopped"
        );
    }

    #[nuclei::test(threads = 0)]
    async fn scheduled_and_running_pending_fetches_share_one_bound() {
        let shutdown = SyncShutdownHandle::new(2, test_network());
        let first = Cid::new_v1(0x55, Code::Sha2_256.digest(b"first"));
        let second = Cid::new_v1(0x55, Code::Sha2_256.digest(b"second"));
        let third = Cid::new_v1(0x55, Code::Sha2_256.digest(b"third"));
        let release = Arc::new(crate::rt::Notify::new());
        let task_release = Arc::clone(&release);

        assert!(shutdown.reserve_pending_dag_fetch(first, Some("peer-a"), None));
        assert!(shutdown
            .spawn_pending_dag_fetch(
                first,
                Some("peer-a"),
                Box::pin(async move {
                    task_release.notified().await;
                }),
            )
            .is_some());
        assert!(shutdown.reserve_pending_dag_fetch(second, Some("peer-b"), None));
        assert_eq!(shutdown.available_pending_dag_fetch_slots(), 0);
        assert!(
            !shutdown.reserve_pending_dag_fetch(third, None, None),
            "a scheduled event must consume the same bound as a running task"
        );
        assert_eq!(shutdown.retained_task_count(), 2);

        shutdown.release_pending_dag_fetch_reservation(&second);
        assert!(shutdown.reserve_pending_dag_fetch(third, None, None));
        release.notify_one();
        shutdown.shutdown().await;
    }

    #[nuclei::test(start_paused = true)]
    async fn shutdown_signals_pending_fetches_before_the_drain_timeout() {
        let shutdown = SyncShutdownHandle::new(1, test_network());
        let root = Cid::new_v1(0x55, Code::Sha2_256.digest(b"pending-root"));
        assert!(shutdown
            .spawn_pending_dag_fetch(root, None, Box::pin(std::future::pending()))
            .is_some());
        crate::rt::yield_now().await;

        let started = crate::rt::time::Instant::now();
        shutdown.shutdown().await;

        assert!(
            started.elapsed() < BACKGROUND_TASK_SHUTDOWN_TIMEOUT,
            "pending fetch waited for the abort deadline instead of the shutdown signal"
        );
    }

    #[test]
    fn shutdown_uses_single_global_budget_for_background_tasks() {
        edge::testing::paused(|edge| async move {
            let shutdown = SyncShutdownHandle::new(4, crate::network::Network::on(edge));

            for _ in 0..3 {
                shutdown.spawn_task(async move {
                    crate::rt::time::sleep(Duration::from_secs(10)).await;
                });
            }

            let started = crate::rt::time::Instant::now();
            shutdown.shutdown().await;
            let elapsed = started.elapsed();

            assert_eq!(elapsed, BACKGROUND_TASK_SHUTDOWN_TIMEOUT);
        })
    }

    /// #1309: a periodic loop must exit on the shutdown signal, not at the end
    /// of its sleep. The pending-DAG sweeps used a bare `sleep(interval)`, so a
    /// task spawned before shutdown kept its `Arc<SyncCoordinator>` (and through
    /// it the store) alive for up to the interval: 60s for the resync sweep.
    ///
    /// The interval here is an hour on purpose. Without the cancellation arm
    /// this test cannot pass by waiting; it can only pass by being woken.
    #[nuclei::test(threads = 0)]
    async fn periodic_loop_exits_on_the_signal_not_the_interval() {
        let shutdown = SyncShutdownHandle::new(4, test_network());
        let exited = Arc::new(AtomicBool::new(false));

        let loop_shutdown = shutdown.clone();
        let loop_exited = Arc::clone(&exited);
        let task = crate::rt::spawn(async move {
            loop {
                if loop_shutdown.is_shutting_down() {
                    break;
                }
                futures::select! {
                    _ = crate::rt::time::sleep(Duration::from_secs(3600)).fuse() => {}
                    _ = loop_shutdown.cancelled().fuse() => break,
                }
            }
            loop_exited.store(true, Ordering::SeqCst);
        });

        // Let the loop reach its sleep so the wakeup, not the entry check, is
        // what ends it.
        crate::rt::yield_now().await;
        assert!(
            !exited.load(Ordering::SeqCst),
            "loop must still be parked before shutdown is signalled"
        );

        shutdown.shutdown().await;

        crate::rt::time::timeout(Duration::from_secs(5), task.join())
            .await
            .expect("loop must wake on the signal, not wait out its interval")
            .expect("loop task should not panic");
        assert!(exited.load(Ordering::SeqCst));
    }

    #[nuclei::test(threads = 0)]
    async fn shutdown_cancels_an_in_flight_pending_resync() {
        let blockstore = Arc::new(blockstore::DefraBlockstore::new(
            Arc::new(storage::RegolithStore::in_memory().expect("in-memory store")),
            true,
        ));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(Vec::new()),
            blockstore,
            crate::network::test_network(),
            crate::sync::SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(BlockingResyncStore::new());
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;
        let coordinator = Arc::new(coordinator);

        let resync_task = crate::rt::spawn({
            let coordinator = Arc::clone(&coordinator);
            async move {
                coordinator
                    .run_pending_dag_resync(Duration::from_secs(3600))
                    .await;
            }
        });
        crate::rt::time::timeout(
            Duration::from_secs(5),
            pending_store.resync_entered.notified(),
        )
        .await
        .expect("resync did not enter durable storage");
        assert!(coordinator.manager().pending_resync_in_flight());

        coordinator.shutdown().await;
        crate::rt::time::timeout(Duration::from_secs(5), resync_task.join())
            .await
            .expect("resync did not stop on shutdown")
            .expect("resync task should not panic");
        assert!(!coordinator.manager().pending_resync_in_flight());
    }

    #[nuclei::test(threads = 0)]
    async fn cancelled_returns_immediately_when_shutdown_already_began() {
        let shutdown = SyncShutdownHandle::new(4, test_network());
        shutdown.shutdown().await;

        crate::rt::time::timeout(Duration::from_secs(5), shutdown.cancelled())
            .await
            .expect("cancelled() must not park once shutdown has begun");
    }

    /// The register-then-check ordering in `cancelled()` is what makes this
    /// pass: a waiter that observed the flag as false must still be woken by
    /// the `notify_waiters` that follows the flag store.
    #[nuclei::test(threads = 0)]
    async fn cancelled_does_not_miss_a_shutdown_racing_its_registration() {
        for _ in 0..256 {
            let shutdown = SyncShutdownHandle::new(4, test_network());
            let waiter_shutdown = shutdown.clone();
            let waiter = crate::rt::spawn(async move { waiter_shutdown.cancelled().await });

            let signaller = crate::rt::spawn(async move { shutdown.shutdown().await });

            crate::rt::time::timeout(Duration::from_secs(5), waiter.join())
                .await
                .expect("cancelled() lost the wakeup and parked forever")
                .expect("waiter should not panic");
            signaller.join().await.expect("signaller should not panic");
        }
    }

    #[nuclei::test(threads = 0)]
    async fn coordinator_threads_max_active_completions_and_normalizes_zero() {
        for (configured, expected) in [
            (crate::sync::DEFAULT_MAX_ACTIVE_COMPLETIONS, 16),
            (2, 2),
            (32, 32),
            (0, 1),
        ] {
            let blockstore = Arc::new(blockstore::DefraBlockstore::new(
                Arc::new(storage::RegolithStore::in_memory().expect("in-memory store")),
                true,
            ));
            let (coordinator, _events) = SyncCoordinator::new(
                TestTransport::new(Vec::new()),
                blockstore,
                crate::network::test_network(),
                crate::sync::SyncConfig {
                    max_active_completions: configured,
                    ..crate::sync::SyncConfig::default()
                },
            )
            .await
            .expect("coordinator");
            assert_eq!(coordinator.completion_capacity(), expected);
            assert_eq!(
                coordinator
                    .sync_status()
                    .await
                    .request_dispatch
                    .completion_capacity,
                expected
            );
            coordinator.shutdown().await;
        }
    }
}
