//! What legitimately varies between the nodes that run a pinc peer.

use std::sync::Arc;

use defra_pinc::PincEndpointConfig;
use edge::Edge;
use p2p::access::AccessMode;
use p2p::sync::SyncConfig;
use storage::stores::RetrySchedule;

use crate::ReplicatorPushOptionsState;

pub struct PincPeerConfig {
    pub endpoint: PincEndpointConfig,
    /// The network runtime the peer's network work runs on.
    pub edge: Edge,
    /// Bound before the peer handles any traffic: block serving, the
    /// coordinator, merge, outbound pushes, and pre-broadcast registration.
    pub document_acp: Arc<dyn acp::DocumentACP>,
    /// Register replicated documents' owners, which is only right under an
    /// authoritative shared ACP.
    pub strict_replicated_doc_access: bool,
    pub sync: SyncConfig,
    /// `Open` serves blocks to any peer; `Controlled` gates them on document
    /// ACP, which is right whenever a node has one.
    pub access_mode: AccessMode,
    /// Re-announce blocks merged from peers on their gossip topics.
    pub rebroadcast_on_merge: bool,
    pub max_merge_depth: usize,
    pub retry_schedule: RetrySchedule,
    /// Per-peer burst capacity of a new replicator's initial replay.
    pub replay_rate_limit_burst: u32,
    /// Per-peer refill rate (documents per second) of a new replicator's
    /// initial replay.
    pub replay_rate_limit_rate: f64,
    /// Reload collection subscriptions persisted in the local store.
    pub load_persisted_collections: bool,
    /// Shared replicator push options, for callers that change them at runtime.
    pub replicator_push_options: Option<ReplicatorPushOptionsState>,
    /// Where each replicator add and removal waits between its durable write
    /// and its live apply; a test holds one change there.
    pub replicator_change_gate: Option<Arc<dyn crate::ReplicatorChangeGate>>,
    /// How often the governance sweep judges again what nothing else
    /// released.
    pub governance_sweep_interval: std::time::Duration,
    /// How long a call to the node API a peer sends may last.
    pub rpc_deadline: std::time::Duration,
    /// What bounds a peer over the node API: places for each peer and the
    /// longest list a call may carry. `transactions_per_peer` is enforced by
    /// the transaction registry the embedder builds
    /// (`DbTransactionRegistry::with_peer_transactions`), not by the peer.
    pub rpc_limits: crate::rpc::RpcLimits,
}

impl PincPeerConfig {
    pub fn new(
        endpoint: PincEndpointConfig,
        document_acp: Arc<dyn acp::DocumentACP>,
        edge: Edge,
    ) -> Self {
        Self {
            endpoint,
            edge,
            document_acp,
            strict_replicated_doc_access: false,
            sync: SyncConfig::default(),
            access_mode: AccessMode::Controlled,
            rebroadcast_on_merge: false,
            max_merge_depth: db::merge::DEFAULT_MAX_MERGE_DEPTH,
            retry_schedule: RetrySchedule::default(),
            replay_rate_limit_burst: db::merge::push_docs_replay::DEFAULT_REPLAY_RATE_LIMIT_BURST,
            replay_rate_limit_rate: db::merge::push_docs_replay::DEFAULT_REPLAY_RATE_LIMIT_RATE,
            load_persisted_collections: true,
            replicator_push_options: None,
            replicator_change_gate: None,
            governance_sweep_interval: db::merge::governance::SWEEP_INTERVAL,
            rpc_deadline: crate::rpc::DEFAULT_CALL_DEADLINE,
            rpc_limits: crate::rpc::RpcLimits::default(),
        }
    }
}
