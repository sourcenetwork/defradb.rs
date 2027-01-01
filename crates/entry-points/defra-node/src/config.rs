//! Configuration types for the embedded DefraDB node.

use std::sync::Arc;
use std::time::Duration;

use defra_core::signing_mode::{effective_block_signing, SigningChoice, SigningSettings};

#[cfg(feature = "http")]
use db::{DEFAULT_TRANSACTION_CLEANUP_INTERVAL, DEFAULT_TRANSACTION_IDLE_TIMEOUT};

/// Document ACP configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum DocumentAcpConfig {
    #[default]
    Local,
    /// Document ACP via a vera.rs node.
    #[cfg(feature = "vera")]
    Vera(crate::VeraConfig),
    /// Document ACP with an operator-pinned ML-DSA finality transition.
    #[cfg(feature = "vera")]
    VeraTransition(crate::VeraConfig, crate::Mldsa65FinalityConfig),
    /// Document ACP via a provider the host built.
    #[cfg(feature = "vera")]
    Provider(crate::DocumentAcpProvider),
    /// Document ACP via a Vera node this node runs in its own process.
    #[cfg(feature = "embedded-vera")]
    EmbeddedVera(Box<crate::EmbeddedVeraConfig>),
}

impl DocumentAcpConfig {
    /// Whether document access control is Vera, which makes the node sign
    /// every block it writes ([`NodeConfig::effective_signing`]).
    pub fn is_vera(&self) -> bool {
        !matches!(self, Self::Local)
    }

    /// The builder method that selects this configuration.
    fn setting(&self) -> &'static str {
        match self {
            Self::Local => "the default document access control",
            #[cfg(feature = "vera")]
            Self::Vera(_) => "NodeBuilder::with_vera",
            #[cfg(feature = "vera")]
            Self::VeraTransition(..) => "NodeBuilder::with_vera_transition",
            #[cfg(feature = "vera")]
            Self::Provider(_) => "NodeBuilder::with_document_acp_provider",
            #[cfg(feature = "embedded-vera")]
            Self::EmbeddedVera(_) => "NodeBuilder::with_embedded_vera",
        }
    }
}

/// Configuration for the optional HTTP GraphQL server.
#[cfg(feature = "http")]
pub struct HttpConfig {
    pub address: std::net::SocketAddr,
    pub(crate) request_timeout: Duration,
    pub(crate) commit_timeout: Duration,
    pub(crate) transaction_idle_timeout: Duration,
    pub(crate) transaction_cleanup_interval: Duration,
    pub(crate) extra_routes: Option<axum::Router>,
    pub(crate) authenticated_routes: Option<axum::Router>,
    pub(crate) router_transform: Option<defra_http::RouterTransform>,
    pub(crate) listener: Option<std::net::TcpListener>,
    pub(crate) collection_management: bool,
    pub(crate) max_backup_size: u64,
}

#[cfg(feature = "http")]
impl HttpConfig {
    pub fn new(port: u16) -> Self {
        Self::with_addr(std::net::SocketAddr::from(([127, 0, 0, 1], port)))
    }

    pub fn with_addr(addr: impl Into<std::net::SocketAddr>) -> Self {
        Self {
            address: addr.into(),
            request_timeout: Duration::from_secs(
                defra_http::ServerConfig::default().request_timeout,
            ),
            commit_timeout: Duration::from_millis(
                defra_http::ServerConfig::default().commit_timeout_ms,
            ),
            transaction_idle_timeout: DEFAULT_TRANSACTION_IDLE_TIMEOUT,
            transaction_cleanup_interval: DEFAULT_TRANSACTION_CLEANUP_INTERVAL,
            extra_routes: None,
            authenticated_routes: None,
            router_transform: None,
            listener: None,
            collection_management: false,
            max_backup_size: defra_http::ServerConfig::default().max_backup_size,
        }
    }

    /// Serve on a listener the caller has already bound.
    ///
    /// Binding first is the only way to serve on an ephemeral port (bind
    /// port 0) and know which one it is: choosing a free port, releasing it
    /// and handing over the address leaves a window in which another process
    /// can take it. The node serves on this listener even if `address` is
    /// changed afterwards.
    pub fn with_listener(listener: std::net::TcpListener) -> crate::Result<Self> {
        let mut config = Self::with_addr(listener.local_addr()?);
        config.listener = Some(listener);
        Ok(config)
    }

    /// Set the HTTP request timeout.
    ///
    /// `Duration::ZERO` disables request timeouts.
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Set the server-side bound on waiting for a transaction commit.
    ///
    /// `Duration::ZERO` disables the bound. A commit still running when the
    /// bound passes keeps running.
    pub fn with_commit_timeout(mut self, timeout: Duration) -> Self {
        self.commit_timeout = timeout;
        self
    }

    /// Set the largest backup file a backup import over HTTP accepts, in
    /// bytes.
    ///
    /// `0` sets no cap. With a cap, an import must send a Content-Length.
    pub fn with_max_backup_size(mut self, bytes: u64) -> Self {
        self.max_backup_size = bytes;
        self
    }

    /// Set the max idle age for explicit HTTP transactions.
    ///
    /// `Duration::ZERO` disables idle transaction cleanup.
    pub fn with_transaction_idle_timeout(mut self, timeout: Duration) -> Self {
        self.transaction_idle_timeout = timeout;
        self
    }

    /// Set the interval between explicit HTTP transaction cleanup sweeps.
    ///
    /// Must be non-zero when transaction idle cleanup is enabled.
    pub fn with_transaction_cleanup_interval(mut self, interval: Duration) -> Self {
        self.transaction_cleanup_interval = interval;
        self
    }

    /// Application routes authenticated by the node without inventing an
    /// application permission. Their owning handlers still decide access.
    pub fn with_authenticated_routes(mut self, routes: axum::Router) -> Self {
        self.authenticated_routes = Some(routes);
        self
    }

    pub fn with_extra_routes(mut self, extra: axum::Router) -> Self {
        self.extra_routes = Some(extra);
        self
    }

    /// Wrap the complete HTTP router after native and application routes are
    /// assembled, so application middleware can cover both and their fallback.
    pub fn with_router_transform(mut self, transform: defra_http::RouterTransform) -> Self {
        self.router_transform = Some(transform);
        self
    }

    /// Serve collection management (`/actions`, deleting collections and
    /// versions, purge), as `defradb start` and Go's server do. Off by
    /// default: an application embedding a node exposes collection
    /// observation only, unless it opts in. `/purge` also needs development
    /// mode, without which it answers 403: [`crate::NodeBuilder::with_development`]
    /// turns it on, and opens the other development routes too. It needs a
    /// purge handler as well (`NodeBuilder::with_purge_handler`), without
    /// which it answers 501: the application wipes the store and restarts
    /// the node.
    pub fn with_collection_management(mut self, enabled: bool) -> Self {
        self.collection_management = enabled;
        self
    }
}

/// Storage persistence hints for ACP/NAC setup.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Persistence {
    #[default]
    Memory,
    Persistent,
}

/// Where a node's signing identity comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum NodeSigning {
    #[default]
    Disabled,
    /// The node creates its identity, from `key` or freshly generated, and
    /// registers it in the signing registry.
    Enabled { key: Option<SigningKey> },
    /// An identity already in the signing registry, by DID. It needs a local
    /// key or a remote signer.
    RegisteredIdentity { did: String },
}

/// Explicit node signing key material.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SigningKey {
    Secp256k1(Vec<u8>),
    Secp256r1(Vec<u8>),
    Ed25519(Vec<u8>),
    MlDsa65(Vec<u8>),
}

/// The P2P transport a node runs.
// A config is built once per node, so the size of its largest variant costs nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub enum TransportConfig {
    #[default]
    None,
    #[cfg(feature = "p2p")]
    Pinc(PincConfig),
}

/// The pinc transport's configuration: direct connections, and topics through
/// the hubs it names or directly over those connections when it names none.
#[cfg(feature = "p2p")]
#[derive(Debug, Clone, PartialEq)]
pub struct PincConfig {
    /// The UDP address the endpoint binds; port 0 picks one. Loopback
    /// (`127.0.0.1:0`) by default: loopback as `defradb start`, so only this
    /// host can connect until the embedder names a wider bind, but on a port
    /// the OS picks rather than its 9171, as one process may run several
    /// nodes. A wildcard IP (`0.0.0.0`) lists the address of every
    /// interface, never loopback.
    pub bind: std::net::SocketAddr,
    /// Addresses peers reach the node at that are on none of its
    /// interfaces (a public address in front of a NAT); listed first.
    pub public_addrs: Vec<std::net::SocketAddr>,
    /// Who may connect in. Defaults to every peer.
    pub allowlist: defra_pinc::PincAllowlistConfig,
    /// Path of the secret key file; what it means depends on `peer_key`.
    pub secret_key_path: Option<std::path::PathBuf>,
    /// Where the secret key lives.
    pub peer_key: PeerKeySource,
    /// The most established sessions with peers, 1 to 65,536 (default 64); see
    /// [`defra_pinc::PincEndpointConfig::max_connections`] for how the hubs
    /// share the table and what a refused peer sees.
    pub max_connections: usize,
    /// The most topics the endpoint tracks at once (`1..=4096`, default 4096).
    /// This setting is exposed on the Rust embedder (`defra-node`) builder;
    /// `defradb start` and FFI keep the default ceiling.
    pub max_topics: usize,
    /// How long a block sync waits for a provider's blocks, Go's
    /// `P2PBlockSyncTimeout`. Defaults to 30 s.
    pub block_sync_timeout: std::time::Duration,
    /// The pinc hubs topics run through, as `<peer id>@<udp address>`, or
    /// with one stream carrier address (`tcp://`, `ws://`, `wss://`). With
    /// none, gossip and the KMS key exchange go directly to connected peers.
    pub hubs: Vec<String>,
    /// The certificate the node trusts besides the system's roots when it
    /// dials a `wss://` hub carrier, as a PEM path.
    pub hub_ca: Option<std::path::PathBuf>,
    /// Peers dialed at start, as `<peer id>@<udp address>`. One that does
    /// not answer is logged and does not fail the start.
    pub bootstrap_peers: Vec<String>,
    /// Re-announce blocks merged from peers on their topics, so subscribers
    /// with no route to the author still receive them through whichever peer
    /// merged them. Signatures are verified on merge, so a rebroadcasting
    /// node never vouches for content it did not verify.
    pub rebroadcast_on_merge: bool,
    /// When the sweep of blocks fetched from peers and never merged runs. A
    /// store that does not persist never sweeps.
    pub orphan_sweep: db::block::orphan_gc::OrphanSweepConfig,
    /// The most blocks of one document history a merge takes in one go, at
    /// least 1; a longer one merges in turns, as `defradb start
    /// --max-merge-depth` sets.
    pub max_merge_depth: usize,
    /// Reload collection subscriptions persisted in the local store.
    pub load_persisted_collections: bool,
    /// Sync limits and the replicator retry ladder.
    pub sync: SyncTuning,
    /// Where each replicator add and removal waits between its durable write
    /// and its live apply; a test holds one change there.
    pub replicator_change_gate: Option<ReplicatorChangeGateHandle>,
}

/// An embedder's [`defra_p2p_adapter::ReplicatorChangeGate`], compared by
/// identity.
#[cfg(feature = "p2p")]
#[derive(Clone)]
pub struct ReplicatorChangeGateHandle(pub Arc<dyn defra_p2p_adapter::ReplicatorChangeGate>);

#[cfg(feature = "p2p")]
impl std::fmt::Debug for ReplicatorChangeGateHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReplicatorChangeGateHandle")
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "p2p")]
impl PartialEq for ReplicatorChangeGateHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[cfg(feature = "p2p")]
impl Default for PincConfig {
    fn default() -> Self {
        Self {
            bind: std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            public_addrs: Vec::new(),
            allowlist: defra_pinc::PincAllowlistConfig::default(),
            secret_key_path: None,
            peer_key: PeerKeySource::default(),
            max_connections: defra_pinc::PincEndpointConfig::DEFAULT_MAX_CONNECTIONS,
            max_topics: defra_pinc::PincEndpointConfig::DEFAULT_MAX_TOPICS,
            block_sync_timeout: defra_pinc::PincEndpointConfig::DEFAULT_BLOCK_SYNC_TIMEOUT,
            hubs: Vec::new(),
            hub_ca: None,
            bootstrap_peers: Vec::new(),
            rebroadcast_on_merge: false,
            orphan_sweep: db::block::orphan_gc::OrphanSweepConfig::default(),
            max_merge_depth: db::merge::DEFAULT_MAX_MERGE_DEPTH,
            load_persisted_collections: true,
            sync: SyncTuning::default(),
            replicator_change_gate: None,
        }
    }
}

/// Sync limits and the replicator retry ladder.
#[cfg(feature = "p2p")]
#[derive(Debug, Clone, PartialEq)]
pub struct SyncTuning {
    /// Maximum concurrent DAG fetch tasks. Lower values reduce resource pressure
    /// on constrained clients (mobile, embedded). Default: 4.
    pub max_concurrent_dag_fetches: usize,
    /// Maximum concurrent push tasks for sending blocks to replicators.
    /// Default: 8.
    pub max_concurrent_push_tasks: usize,
    /// Maximum CAR serves run at once for peers catching up from this node; a
    /// request past it waits briefly, then is answered busy. Each serve holds
    /// up to 32 MiB. Default: 16.
    pub max_active_car_serves: usize,
    /// Maximum completion events (fetch completions, replies, peer lifecycle)
    /// handled at once by the event dispatcher. Values below 1 are normalized
    /// to 1, values above `regolith::sync::Semaphore::MAX_PERMITS`
    /// (`usize::MAX >> 6`) to that limit. Default: 16.
    pub max_active_completions: usize,
    /// Maximum document IDs accepted in a single DocSync request. Default: 1000.
    pub max_doc_sync_request_doc_ids: usize,
    /// Per-peer rate limit burst capacity (max tokens in bucket). Default: 500.
    pub rate_limit_burst: u32,
    /// Per-peer rate limit refill rate (tokens per second). Default: 50.
    pub rate_limit_rate: f64,
    /// Per-peer initial-replay burst capacity. Default: 500.
    pub replay_rate_limit_burst: u32,
    /// Per-peer initial-replay refill rate (tokens per second). Default: 50.
    pub replay_rate_limit_rate: f64,
    /// Maximum pending-DAG registrations held while block sync completes missing
    /// links; overflow is nacked back to the pusher. Each source peer may use
    /// at most one quarter of this capacity. Default: 1000.
    pub max_pending_dags: usize,
    /// Bytes of durable records one peer may hold for gossip heads refused
    /// at admission; past it they are dropped and reported. Default: room
    /// for a million Shinzo Log heads.
    pub gossip_deferral_peer_bytes: u64,
    /// Bytes of durable records all peers together may hold for refused
    /// gossip heads. Default: four times the per-peer budget.
    pub gossip_deferral_total_bytes: u64,
    /// Bytes of saved writes' announcements that may wait to be published. A
    /// write that finds them full waits for room before it is saved.
    /// Default: 64 MiB.
    pub broadcast_pending_bytes: usize,
    /// How long nothing may be published before writes stop waiting for room
    /// and announcements that find none are dropped and reported. Keep it
    /// under the query timeout. Default: 10 seconds.
    pub broadcast_wait_deadline: std::time::Duration,
    /// Seconds between replicator retries, the last one repeating; `None`
    /// keeps the Go-compatible default ladder.
    pub replicator_retry_intervals: Option<Vec<u64>>,
    /// How often the fallback sweep judges again the composites governance
    /// deferred and the changes parked on an ACP refusal that nothing else
    /// released. Default: one minute
    /// ([`db::merge::governance::SWEEP_INTERVAL`]).
    pub governance_sweep_interval: std::time::Duration,
    /// Whether local document broadcasts also publish on per-document topics
    /// in addition to collection topics. Embedders that replicate by collection
    /// only set this to `false` so topic count stays bounded by collection
    /// count; peers that follow only a document topic (without subscribing to
    /// its collection) will not receive gossip updates when this is `false`.
    /// This setting is exposed on the Rust embedder (`defra-node`) builder;
    /// `defradb start` and FFI keep the default (`true`).
    pub publish_document_topics: bool,
}

#[cfg(feature = "p2p")]
impl Default for SyncTuning {
    fn default() -> Self {
        let defaults = p2p::sync::SyncConfig::default();
        Self {
            max_concurrent_dag_fetches: defaults.max_concurrent_dag_fetches,
            max_concurrent_push_tasks: defaults.max_concurrent_push_tasks,
            max_active_car_serves: defaults.max_active_car_serves,
            max_active_completions: defaults.max_active_completions,
            max_doc_sync_request_doc_ids: defaults.max_doc_sync_request_doc_ids,
            rate_limit_burst: defaults.rate_limit_burst,
            rate_limit_rate: defaults.rate_limit_rate,
            replay_rate_limit_burst: db::merge::push_docs_replay::DEFAULT_REPLAY_RATE_LIMIT_BURST,
            replay_rate_limit_rate: db::merge::push_docs_replay::DEFAULT_REPLAY_RATE_LIMIT_RATE,
            max_pending_dags: defaults.max_pending_dags,
            gossip_deferral_peer_bytes: defaults.gossip_deferral_peer_bytes,
            gossip_deferral_total_bytes: defaults.gossip_deferral_total_bytes,
            broadcast_pending_bytes: defaults.broadcast_pending_bytes,
            broadcast_wait_deadline: defaults.broadcast_wait_deadline,
            replicator_retry_intervals: None,
            governance_sweep_interval: db::merge::governance::SWEEP_INTERVAL,
            publish_document_topics: defaults.publish_document_topics,
        }
    }
}

#[cfg(feature = "p2p")]
impl SyncTuning {
    pub(crate) fn sync_config(&self) -> p2p::sync::SyncConfig {
        p2p::sync::SyncConfig {
            max_concurrent_dag_fetches: self.max_concurrent_dag_fetches,
            max_concurrent_push_tasks: self.max_concurrent_push_tasks,
            max_active_car_serves: self.max_active_car_serves,
            max_active_completions: self.max_active_completions,
            max_doc_sync_request_doc_ids: self.max_doc_sync_request_doc_ids,
            rate_limit_burst: self.rate_limit_burst,
            rate_limit_rate: self.rate_limit_rate,
            max_pending_dags: self.max_pending_dags,
            gossip_deferral_peer_bytes: self.gossip_deferral_peer_bytes,
            gossip_deferral_total_bytes: self.gossip_deferral_total_bytes,
            publish_document_topics: self.publish_document_topics,
            broadcast_pending_bytes: self.broadcast_pending_bytes,
            broadcast_wait_deadline: self.broadcast_wait_deadline,
            ..Default::default()
        }
    }

    pub(crate) fn retry_schedule(&self) -> crate::Result<storage::stores::RetrySchedule> {
        match &self.replicator_retry_intervals {
            Some(intervals) => storage::stores::RetrySchedule::new(intervals.clone())
                .map_err(crate::Error::InvalidRetrySchedule),
            None => Ok(storage::stores::RetrySchedule::default()),
        }
    }
}

/// Where a node keeps its peer key.
#[cfg(feature = "p2p")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PeerKeySource {
    /// In the file at [`PincConfig::secret_key_path`], created there when
    /// absent: 64 bytes holding the Ed25519 and ML-DSA-65 seeds, or a legacy
    /// 32-byte Ed25519 seed upgraded once with an independent ML-DSA-65 seed.
    /// With no path both seeds are new on every start.
    #[default]
    File,
    /// In the node's store, or in the application keyring
    /// ([`NodeConfig::peer_keyring`]), both seed halves together. Here
    /// `secret_key_path` only names an Ed25519 key file from before the node
    /// kept its key in the store: it is imported when the store has none and
    /// never written.
    Store,
}

/// Node assembly configuration: what [`crate::NodeBuilder`]'s setters fill in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeConfig {
    /// Optional application-owned keyring for the transport identity.
    pub peer_keyring: Option<crate::PeerKeyring>,
    /// A transport identity for this start only, used ahead of the keyring
    /// and the store, and recorded in neither.
    pub start_peer_key: Option<crate::StartPeerKey>,
    pub persistence: Persistence,
    pub transport: TransportConfig,
    /// The network runtime the node's networking runs on: its transport,
    /// its database's network work and the pool's stuck-poll monitor. A node
    /// with a transport that names none runs them on the process's own
    /// ([`edge::on_demand`]); a node without networking starts none.
    pub edge: Option<edge::Edge>,
    /// Where the node's signing identity comes from. A node whose
    /// `document_acp` is Vera signs even when this is
    /// [`NodeSigning::Disabled`] ([`Self::effective_signing`]).
    pub signing: NodeSigning,
    /// Keep the identity `signing` configures but write unsigned blocks, as a
    /// Go node with a `NodeIdentity` and `EnableSigning` off. Refused when
    /// `document_acp` is Vera.
    pub identity_only: bool,
    /// Run each request as its caller, never as the node, while the node
    /// still signs with its identity: a request that names nobody acts as
    /// no one. `identity_only` implies it.
    pub requests_as_callers: bool,
    pub document_acp: DocumentAcpConfig,
    pub query_limits: query::QueryLimits,
    /// Retries of a conflicting transaction; `None` keeps the database default.
    pub max_txn_retries: Option<u32>,
    /// Interval for the deferred index and owed reindex maintenance sweep.
    pub deferred_index_sweep: Option<Duration>,
    /// How long the node commits no write before it compacts its store;
    /// `None` keeps the database default, zero turns it off.
    pub compact_idle_after: Option<Duration>,
    /// The soft deadline a clean close checks before each compaction slice; `None` keeps
    /// the database default, zero turns it off.
    pub compact_on_close_budget: Option<Duration>,
    /// Interval for the vector index rebuild and merge sweep; zero disables it.
    pub vector_index_sweep: Option<Duration>,
    /// Bytes per block chunk; `None` keeps the database default.
    pub chunk_size: Option<usize>,
    /// Bytes vector indexes may keep in memory between searches, across
    /// every index on the node; `None` keeps the database default.
    pub vector_memory_budget: Option<u64>,
    /// Enable node access control at startup, owned by the node identity
    /// unless `node_acp_owner` names another.
    pub node_acp_enabled: bool,
    /// The DID that owns node access control when it is enabled at startup:
    /// the identity starting the node, as Go's `start` takes it.
    pub node_acp_owner: Option<String>,
    /// Development mode, `defradb start --development`: the node serves what
    /// only a development node may (purge, dump, backup import and export,
    /// lens modules named by a path on the node's disk). Off by default.
    pub development: bool,
    /// Deadline of each step of a request; `None` keeps the engine default.
    pub query_timeout: Option<Duration>,
    /// Deadline for preparing remote relationship authority.
    pub relationship_lookup_timeout: Option<Duration>,
    /// The introspection cache; `None` keeps it on.
    pub introspection_cache: Option<bool>,
    /// Compiled queries; `None` keeps them on.
    pub compiled_queries: Option<bool>,
    /// On-disk limit of the compiled queries in bytes; `None` keeps the default.
    pub compiled_query_cache_bytes: Option<u64>,
    /// Telling peers the query shapes compiled and preparing theirs; `None` keeps it on.
    pub compiled_query_sharing: Option<bool>,
    /// The gate every compiled-query round passes before it runs.
    pub compiled_query_gate: Option<CompiledQueryGateHandle>,
    /// The embedder's check on replicated documents; `None` keeps them all.
    pub replication_filter: Option<ReplicationFilterHandle>,
    /// The gate index backfills pass before each batch; `None` holds none.
    pub index_build_gate: Option<IndexBuildGateHandle>,
    /// The gate collection actions pass after committing their start record.
    pub action_start_gate: Option<ActionStartGateHandle>,
    /// The gate a backup export passes before it checks each document, and
    /// tells when its task ends; `None` holds none.
    pub backup_export_gate: Option<BackupExportGateHandle>,
    /// Documents an index backfill may index in one transaction; `None`
    /// uses the built-in page size.
    pub backfill_batch_docs: Option<usize>,
    /// The gate explicit transaction commits pass before they are handed to
    /// their owner.
    pub commit_gate: Option<CommitGateHandle>,
    /// The directory store backups go into (`defra.backup.store`); `None`
    /// refuses them. Unused by a node whose store is in memory.
    pub backup_dir: Option<std::path::PathBuf>,
}

impl NodeConfig {
    /// The signing the node runs with. A node whose document access control
    /// is Vera signs every block it writes: with no signing configured it
    /// generates an identity to sign with, which requests that name nobody
    /// do not act as, and `identity_only` is refused.
    pub fn effective_signing(&self) -> crate::Result<NodeSigning> {
        let choice = if self.identity_only {
            SigningChoice::Off
        } else if self.signing == NodeSigning::Disabled {
            SigningChoice::Unset
        } else {
            SigningChoice::On
        };
        let signs = effective_block_signing(
            choice,
            self.document_acp.is_vera(),
            SigningSettings {
                signing: "NodeBuilder::with_identity_only",
                access_control: self.document_acp.setting(),
            },
        )?;
        Ok(match &self.signing {
            NodeSigning::Disabled if signs => NodeSigning::Enabled { key: None },
            configured => configured.clone(),
        })
    }
}

/// An embedder's [`db::index::build_gate::IndexBuildGate`], compared by
/// identity.
#[derive(Clone)]
pub struct IndexBuildGateHandle(pub Arc<dyn db::index::build_gate::IndexBuildGate>);

impl std::fmt::Debug for IndexBuildGateHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IndexBuildGateHandle")
            .finish_non_exhaustive()
    }
}

impl PartialEq for IndexBuildGateHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// An embedder's [`db::backup::ExportGate`], compared by identity.
#[derive(Clone)]
pub struct BackupExportGateHandle(pub Arc<dyn db::backup::ExportGate>);

impl std::fmt::Debug for BackupExportGateHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BackupExportGateHandle")
            .finish_non_exhaustive()
    }
}

impl PartialEq for BackupExportGateHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// An embedder's [`ActionStartGate`](crate::ActionStartGate), compared by identity.
#[derive(Clone)]
pub struct ActionStartGateHandle(pub Arc<dyn crate::ActionStartGate>);

impl std::fmt::Debug for ActionStartGateHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ActionStartGateHandle")
            .finish_non_exhaustive()
    }
}

impl PartialEq for ActionStartGateHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// An embedder's [`db::CommitGate`], compared by identity.
#[derive(Clone)]
pub struct CommitGateHandle(pub Arc<dyn db::CommitGate>);

impl std::fmt::Debug for CommitGateHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CommitGateHandle")
            .finish_non_exhaustive()
    }
}

impl PartialEq for CommitGateHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// An embedder's [`db::replication_filter::ReplicationFilter`], compared by
/// identity.
#[derive(Clone)]
pub struct ReplicationFilterHandle(pub Arc<dyn db::replication_filter::ReplicationFilter>);

impl std::fmt::Debug for ReplicationFilterHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReplicationFilterHandle")
            .finish_non_exhaustive()
    }
}

impl PartialEq for ReplicationFilterHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A [`db::compiled_queries::CompiledQueryGate`] the node was built with, compared by identity.
#[derive(Clone)]
pub struct CompiledQueryGateHandle(pub Arc<dyn db::compiled_queries::CompiledQueryGate>);

impl std::fmt::Debug for CompiledQueryGateHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CompiledQueryGateHandle")
            .finish_non_exhaustive()
    }
}

impl PartialEq for CompiledQueryGateHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[cfg(all(test, feature = "p2p"))]
mod sync_tuning_tests {
    use super::SyncTuning;

    #[test]
    fn default_sync_tuning_sets_max_active_completions() {
        let tuning = SyncTuning::default();
        assert_eq!(
            tuning.max_active_completions,
            p2p::sync::DEFAULT_MAX_ACTIVE_COMPLETIONS
        );
        assert_eq!(tuning.max_active_completions, 16);
        assert_eq!(tuning.sync_config().max_active_completions, 16);
    }

    #[test]
    fn custom_max_active_completions_flows_into_sync_config() {
        for value in [0, 2, 32] {
            let tuning = SyncTuning {
                max_active_completions: value,
                ..SyncTuning::default()
            };
            assert_eq!(tuning.sync_config().max_active_completions, value);
        }
    }
}
