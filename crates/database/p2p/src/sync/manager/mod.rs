//! Sync manager for coordinating P2P block synchronization.
//!
//! The SyncManager handles:
//! - Processing incoming PushLog messages
//! - Storing blocks in the blockstore with merge tracking
//! - Emitting events for database-layer CRDT merging
//! - Broadcasting local changes to the network
//!
//! # Architecture Note
//!
//! The P2P layer handles block storage and network coordination.
//! The actual CRDT merge is performed by the database layer.
//! This matches Go's architecture where p2p calls db.Merge().

mod config;
pub(crate) mod diagnostics;
mod event_lanes;
mod events;
pub(crate) mod links;
pub(crate) mod log_throttle;
pub(crate) mod pending;
mod process;
#[cfg(test)]
pub(crate) use process::BlockingPendingDagStore;
pub(crate) mod walk_stats;

pub use config::{
    default_rate_limit_backoff, SyncConfig, DEFAULT_BROADCAST_PENDING_BYTES,
    DEFAULT_BROADCAST_WAIT_DEADLINE, DEFAULT_GOSSIP_HINT_MAX_BYTES,
    DEFAULT_GOSSIP_HINT_MAX_PER_ORIGIN, DEFAULT_GOSSIP_HINT_MAX_TOTAL, DEFAULT_GOSSIP_HINT_TTL,
    DEFAULT_MAX_ACTIVE_CAR_SERVES, DEFAULT_MAX_ACTIVE_COMPLETIONS,
    DEFAULT_MAX_ACTIVE_PUSHES_PER_PEER, DEFAULT_MAX_CONCURRENT_DAG_FETCHES,
    DEFAULT_MAX_CONCURRENT_PUSH_TASKS, DEFAULT_MAX_DOC_SYNC_REQUEST_DOC_IDS,
    DEFAULT_MAX_PENDING_DAGS, DEFAULT_PUSH_QUEUE_BYTE_CAPACITY, DEFAULT_PUSH_QUEUE_CAPACITY,
    DEFAULT_PUSH_SEND_TIMEOUT, DEFAULT_RATE_LIMIT_BACKOFF_SECS, DEFAULT_RATE_LIMIT_BURST,
    DEFAULT_RATE_LIMIT_RATE,
};
pub(crate) use config::{DEFAULT_GOSSIP_DEFERRAL_PEER_BYTES, DEFAULT_GOSSIP_DEFERRAL_TOTAL_BYTES};
pub use diagnostics::{
    record_gossip_decode_failure_sample, GossipDecodeFailureSample, SyncDiagnostics,
    SyncDiagnosticsSnapshot,
};
pub use event_lanes::SyncEventReceiver;
pub use events::{DagFetchPeerPermit, SyncEvent};
pub use walk_stats::MissingLinkWalkSnapshot;
// Coordinator dispatch helper (#1116 stage 2) needs to name this type in its
// signature; the `pending` module itself stays private.
pub(crate) use pending::PendingDag;
pub(crate) use process::PendingDagLease;
pub use process::SyncManager;
pub(crate) use process::{BlockSyncCompletionTracker, FetchCompletion};
