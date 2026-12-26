//! Sync manager configuration.

use std::time::Duration;

use crate::message::MAX_DOC_IDS;
use crate::sync::coordinator::dag_context::DEFAULT_BLOCK_SYNC_TIMEOUT;

/// Default maximum number of concurrent DAG fetch tasks.
///
/// Lowered from 16 to 4 for mobile client compatibility — 16 concurrent
/// fetchers exhaust rate limiters and crash the transport on constrained networks.
pub const DEFAULT_MAX_CONCURRENT_DAG_FETCHES: usize = 4;

/// Default maximum number of concurrent push tasks.
///
/// This is the size of the fixed outbound push worker pool: exactly this many
/// worker tasks drain the push backlog for the coordinator's lifetime.
pub const DEFAULT_MAX_CONCURRENT_PUSH_TASKS: usize = 8;

/// Default maximum queued outbound push jobs (#1099).
///
/// Jobs queue as compact specs (head block + identifiers); overflow is
/// rejected with an explicit outcome that feeds the persisted retry ladder.
pub const DEFAULT_PUSH_QUEUE_CAPACITY: usize = 1024;

/// Default maximum resident bytes across queued outbound push jobs (#1099).
///
/// Prevents a few large head blocks from defeating the item bound. A single
/// job larger than this is admitted only when the queue is empty.
pub const DEFAULT_PUSH_QUEUE_BYTE_CAPACITY: usize = 32 * 1024 * 1024;

/// Default maximum push jobs concurrently in flight to one peer (#1099).
///
/// Must stay below `max_concurrent_push_tasks` so one nonresponsive peer
/// cannot occupy every worker. Peers whose last send failed on transport
/// share one such cap, so any number of them cannot either.
pub const DEFAULT_MAX_ACTIVE_PUSHES_PER_PEER: usize = 4;

/// Default number of CAR serves a node runs at once for its peers (#2536).
///
/// Each serve holds up to twice `CAR_MAX_BYTES` (the collected blocks and the
/// encoded response) until its write finishes, so this bounds serve memory
/// at 512 MiB. Four peers fetching at the default
/// `max_concurrent_dag_fetches` fit without waiting.
pub const DEFAULT_MAX_ACTIVE_CAR_SERVES: usize = 16;

/// Default number of completion events the event dispatcher runs at once.
/// More than the fetch slots (four by default), so reply and terminal events
/// find a free one.
pub const DEFAULT_MAX_ACTIVE_COMPLETIONS: usize = 16;

/// Default maximum document IDs accepted in one DocSync request.
pub const DEFAULT_MAX_DOC_SYNC_REQUEST_DOC_IDS: usize = MAX_DOC_IDS;

/// Default per-peer rate limit burst capacity.
pub const DEFAULT_RATE_LIMIT_BURST: u32 = 500;

/// Default per-peer rate limit refill rate (tokens per second).
pub const DEFAULT_RATE_LIMIT_RATE: f64 = 50.0;

/// Default per-peer rate-limit backoff ladder, in seconds.
///
/// Mirrors the persisted replicator retry ladder: seconds-to-hours, capped at
/// 12 hours, so abusive peers are retried less aggressively over time.
pub const DEFAULT_RATE_LIMIT_BACKOFF_SECS: &[u64] = &[
    30, 60, 120, 240, 480, 960, 1920, 3600, 7200, 14400, 28800, 43200,
];

/// Default timeout for one outbound PushLog send to a replicator peer.
pub const DEFAULT_PUSH_SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// Default wait of a committed write's gossip for room in the pending set or
/// for a publish slot, past which it is dropped and reported (#2489).
pub const DEFAULT_BROADCAST_WAIT_DEADLINE: Duration = Duration::from_secs(30);

/// Default byte budget for committed writes' gossip waiting to be published
/// (their blocks, in the coalescing window or waiting for a slot, #2489).
pub const DEFAULT_BROADCAST_PENDING_BYTES: usize = 64 * 1024 * 1024;

/// Default maximum number of entries in the pending DAGs map.
///
/// Prevents unbounded memory growth when many DAGs arrive faster than they
/// can be resolved via block sync. Overflow is nacked back to the pusher with
/// `RATE_LIMITED_MESSAGE` (#1088 W1) so its retry ladder keeps the doc queued.
pub const DEFAULT_MAX_PENDING_DAGS: usize = 1000;

/// Default bound on the forward frontier one pending root may hold: the
/// distinct absent links a peer names in the blocks it pushes. The registry's
/// reverse index allocates an entry per frontier CID, so without this bound a
/// peer chooses the size of an index that outlives its connection.
pub const DEFAULT_MAX_PENDING_FRONTIER_PER_ROOT: usize = 1024;

/// Default byte budget for one peer's deferred gossip heads: room for a
/// million Shinzo Log heads, measured at 653 bytes each (record key and value
/// plus its sender scope's head entry, #2489).
pub const DEFAULT_GOSSIP_DEFERRAL_PEER_BYTES: u64 = 640 * 1024 * 1024;

/// Default byte budget for every peer's deferred gossip heads together.
pub const DEFAULT_GOSSIP_DEFERRAL_TOTAL_BYTES: u64 = 4 * DEFAULT_GOSSIP_DEFERRAL_PEER_BYTES;

/// Default bound on relayed head hints parked per unroutable origin.
pub const DEFAULT_GOSSIP_HINT_MAX_PER_ORIGIN: usize = 64;

/// Default bound on all relayed head hints parked together.
pub const DEFAULT_GOSSIP_HINT_MAX_TOTAL: usize = 1024;

/// Default byte bound on all relayed head hints parked together: each hint can
/// carry a topic-sized block, so the count bounds alone would let a peer pin
/// tens of megabytes.
pub const DEFAULT_GOSSIP_HINT_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Default lifetime of a relayed head hint parked for an unroutable origin.
pub const DEFAULT_GOSSIP_HINT_TTL: Duration = Duration::from_secs(300);

/// Default rate-limit backoff ladder as durations.
pub fn default_rate_limit_backoff() -> Vec<Duration> {
    DEFAULT_RATE_LIMIT_BACKOFF_SECS
        .iter()
        .map(|seconds| Duration::from_secs(*seconds))
        .collect()
}

/// Configuration for the SyncManager.
#[derive(Debug, Clone)]
pub struct SyncConfig {
    /// Size of the event channel buffer.
    pub event_buffer_size: usize,

    /// Maximum number of concurrent DAG fetch tasks spawned by the coordinator.
    ///
    /// Caps fan-out from DocSync, BranchableSync, and push-driven DAG recovery to
    /// prevent resource exhaustion from a peer advertising a large number of head CIDs.
    pub max_concurrent_dag_fetches: usize,

    /// Maximum number of concurrent push tasks for sending blocks to replicators.
    ///
    /// Sizes the fixed worker pool that drains the outbound push backlog, so
    /// fan-out from `push_to_replicators` cannot
    /// exhaust resources when many documents are created in a burst.
    pub max_concurrent_push_tasks: usize,

    /// Maximum queued outbound push jobs before admission rejects overflow.
    pub push_queue_capacity: usize,

    /// Maximum resident bytes across queued outbound push jobs.
    pub push_queue_byte_capacity: usize,

    /// Maximum push jobs concurrently in flight to a single peer.
    pub max_active_pushes_per_peer: usize,

    /// Maximum CAR serves run at once for peers. A request that finds them
    /// all busy waits briefly for one, the peer holding the fewest going first,
    /// and is answered busy past that wait. Values below 1 are normalized to 1.
    pub max_active_car_serves: usize,

    /// Maximum completion events (fetch completions, replies, peer lifecycle)
    /// handled at once by the event dispatcher. Values below 1 are normalized
    /// to 1, values above `regolith::sync::Semaphore::MAX_PERMITS`
    /// (`usize::MAX >> 6`) to that limit.
    pub max_active_completions: usize,

    /// Maximum document IDs accepted in a single DocSync request.
    ///
    /// Keeps pull-based document sync bounded while allowing deployments to tune
    /// static document-ID batch sizes for filtered-replication workflows.
    pub max_doc_sync_request_doc_ids: usize,

    /// Per-peer rate limit burst capacity (max tokens in bucket).
    pub rate_limit_burst: u32,

    /// Per-peer rate limit refill rate (tokens per second).
    pub rate_limit_rate: f64,

    /// Per-peer backoff ladder after rate-limit refusals.
    pub rate_limit_backoff: Vec<Duration>,

    /// Timeout for one outbound PushLog send to a replicator peer.
    pub push_send_timeout: Duration,

    /// How long a block sync (a CAR fetch) waits for a provider's blocks once
    /// its request is written.
    pub block_sync_timeout: Duration,

    /// Maximum number of pending-DAG registrations held while block sync
    /// completes missing links. Overflow is rejected with a backpressure nack.
    /// Each known source peer may occupy at most one quarter of this capacity.
    /// Values below 1 are normalized to 1 (a zero cap would reject every
    /// missing-link push forever).
    pub max_pending_dags: usize,

    /// Maximum distinct absent links one pending root keeps resident. A wider
    /// DAG is admitted and completed a window at a time: the reverse index
    /// charges memory per link, and the frontier is the peer's choice, so only
    /// this many are indexed until arriving blocks refill the window. Values
    /// below 1 are normalized to 1.
    pub max_pending_frontier_per_root: usize,

    /// How long an unacknowledged pending-DAG entry lives before it is
    /// evicted (`PendingDag::is_expired`); an acknowledged entry never
    /// expires. Values below one second are normalized to one second.
    pub pending_dag_ttl: Duration,

    /// Bytes of durable pending records one source peer may hold for gossip
    /// heads refused at admission (#2489). Past it a refused head is dropped,
    /// counted, logged and reported as a node event.
    pub gossip_deferral_peer_bytes: u64,

    /// Bytes of durable pending records all peers together may hold for
    /// refused gossip heads; keeps many peers from filling the disk.
    pub gossip_deferral_total_bytes: u64,

    /// How long a committed write's gossip waits for room in the pending set
    /// or for a publish slot. Past it the announcement is dropped, counted
    /// and reported as a node event (#2489).
    pub broadcast_wait_deadline: Duration,

    /// Bytes of committed writes' gossip that may wait to be published at
    /// once. A writer that finds it full waits for room (#2489).
    pub broadcast_pending_bytes: usize,

    /// Maximum relayed head hints parked per origin that is not yet
    /// transport-routable. The oldest hint of that origin is evicted first.
    /// Values below 1 are normalized to 1.
    pub gossip_hint_max_per_origin: usize,

    /// Maximum relayed head hints parked for all origins together. The oldest
    /// hint is evicted first. Values below 1 are normalized to 1.
    pub gossip_hint_max_total: usize,

    /// Maximum resident bytes of all relayed head hints parked together. The
    /// oldest hint is evicted first; a hint larger than the whole bound is
    /// dropped instead of admitted.
    pub gossip_hint_max_bytes: usize,

    /// How long a parked head hint waits for its origin to connect before
    /// aging out. Values below one second are normalized to one second.
    pub gossip_hint_ttl: Duration,

    /// Whether local document broadcasts also publish on per-document topics
    /// in addition to collection topics. Embedders that replicate only by
    /// collection set this to `false` so topic count stays bounded by the
    /// number of collections rather than growing with every document.
    pub publish_document_topics: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            event_buffer_size: 256,
            max_concurrent_dag_fetches: DEFAULT_MAX_CONCURRENT_DAG_FETCHES,
            max_concurrent_push_tasks: DEFAULT_MAX_CONCURRENT_PUSH_TASKS,
            push_queue_capacity: DEFAULT_PUSH_QUEUE_CAPACITY,
            push_queue_byte_capacity: DEFAULT_PUSH_QUEUE_BYTE_CAPACITY,
            max_active_pushes_per_peer: DEFAULT_MAX_ACTIVE_PUSHES_PER_PEER,
            max_active_car_serves: DEFAULT_MAX_ACTIVE_CAR_SERVES,
            max_active_completions: DEFAULT_MAX_ACTIVE_COMPLETIONS,
            max_doc_sync_request_doc_ids: DEFAULT_MAX_DOC_SYNC_REQUEST_DOC_IDS,
            rate_limit_burst: DEFAULT_RATE_LIMIT_BURST,
            rate_limit_rate: DEFAULT_RATE_LIMIT_RATE,
            rate_limit_backoff: default_rate_limit_backoff(),
            push_send_timeout: DEFAULT_PUSH_SEND_TIMEOUT,
            block_sync_timeout: DEFAULT_BLOCK_SYNC_TIMEOUT,
            max_pending_dags: DEFAULT_MAX_PENDING_DAGS,
            max_pending_frontier_per_root: DEFAULT_MAX_PENDING_FRONTIER_PER_ROOT,
            pending_dag_ttl: super::pending::PENDING_DAG_TTL,
            gossip_deferral_peer_bytes: DEFAULT_GOSSIP_DEFERRAL_PEER_BYTES,
            gossip_deferral_total_bytes: DEFAULT_GOSSIP_DEFERRAL_TOTAL_BYTES,
            broadcast_wait_deadline: DEFAULT_BROADCAST_WAIT_DEADLINE,
            broadcast_pending_bytes: DEFAULT_BROADCAST_PENDING_BYTES,
            gossip_hint_max_per_origin: DEFAULT_GOSSIP_HINT_MAX_PER_ORIGIN,
            gossip_hint_max_total: DEFAULT_GOSSIP_HINT_MAX_TOTAL,
            gossip_hint_max_bytes: DEFAULT_GOSSIP_HINT_MAX_BYTES,
            gossip_hint_ttl: DEFAULT_GOSSIP_HINT_TTL,
            publish_document_topics: true,
        }
    }
}
