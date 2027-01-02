/// Database struct for DefraDB matching Go's internal/db/db.go.
///
/// The DB struct is the main entry point for DefraDB operations.
/// It manages the root store, creates transactions, and provides
/// access to collections.
use crate::error::{Error, Result};
use crate::index::backfill::BACKFILL_BATCH_DOCS;
#[cfg(not(target_arch = "wasm32"))]
use crate::index::vector::merge_workers::MergeThreads;
use crate::index::vector::merge_workers::VectorMergeWorkers;
pub use crate::search::EmbeddingClientConfig;
use crate::txn::{DbTxn, ViewAcpCleanupClaim};
use crate::NacManagerApi;
use cid::Cid;
use datastore::BasicTxn;
use defra_core::thread_bounds::MaybeSend;
use events::Bus;
use identity::{Identity, RawIdentity};
use kovan_map::HopscotchMap;
use lens::TransformStore;
use rapidhash::fast::RandomState;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use storage::corekv::{
    transact, Key, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryTxn, Store,
};
use storage::DynStore;

mod development;
pub use development::DevelopmentOperation;

pub mod action;
mod background;
mod compaction;
pub use background::Background;
pub use compaction::{DEFAULT_COMPACT_IDLE_AFTER, DEFAULT_COMPACT_ON_CLOSE_BUDGET};
pub mod replication;
pub(crate) mod spawn;
pub mod storage_stats;
pub(crate) mod stored_crdts;

pub use storage::corekv::DEFAULT_MAX_TXN_RETRIES;

/// How long a close, or a drop of the database, waits for the DiskANN merge
/// threads it told to stop. One stops at its next insert, patch or
/// consolidated node, or once a read or commit it is in ends. A thread still
/// running after this is left behind. A close then goes on to the store's
/// own close, which waits for the merge's transaction up to its own timeout
/// and fails while it is open; that close can be run again. The store's
/// directory stays locked until the thread has let the store go, so opening
/// it again before then is refused.
#[cfg(not(target_arch = "wasm32"))]
const MERGE_THREADS_STOP: std::time::Duration = std::time::Duration::from_secs(30);

/// Database options.
#[derive(Clone, Default)]
pub struct DbOptions {
    /// Maximum number of transaction retries.
    pub max_txn_retries: Option<u32>,
    /// Chunk size for large values in the blockstore.
    pub chunk_size: Option<usize>,
    /// Node identity for this database instance.
    ///
    /// The node identity is used for:
    /// - Signing documents and blocks
    /// - Authenticating with the ACP (Access Control Policy) system
    /// - Identifying this node in P2P interactions
    pub node_identity: Option<Arc<RawIdentity>>,
    /// The DID of a node identity whose key this process does not hold: a
    /// node whose identity is a registered remote signer
    /// (`defra.backup.car.seal`). The signing store holds its signer, and a
    /// backup's trailer is sealed through it; without one the node has no
    /// key here to seal with.
    pub node_identity_did: Option<String>,
    /// Fallback OpenAI-compatible embedding base URL.
    pub embedding_url: String,
    /// Fallback embedding model name.
    pub embedding_model: String,
    /// Resolved embedding API key value.
    pub embedding_api_key: String,
    /// The worker pool this database's work runs on: its periodic and
    /// detached jobs, and the pool [`DB::close`] stops before the store
    /// closes. `None` (a test, a one-shot tool) runs them on the process's
    /// default pool.
    pub pool: Option<workers::Pool>,
    /// The embedder's check on replicated documents before their commits
    /// store anything. `None` keeps every document.
    pub replication_filter: Option<Arc<dyn crate::replication_filter::ReplicationFilter>>,
    /// How often maintenance retries deferred indexes and owed reindexes. `None` is five seconds.
    pub deferred_index_sweep: Option<std::time::Duration>,
    /// How often the vector index sweep looks for HNSW rebuilds and DiskANN
    /// merges. `None` is sixty seconds; zero disables the sweep.
    pub vector_index_sweep: Option<std::time::Duration>,
    /// The gate every index backfill passes before each batch. `None` lets
    /// every batch run.
    pub index_build_gate: Option<Arc<dyn crate::index::build_gate::IndexBuildGate>>,
    /// Optional hook after a collection action's start record commits.
    pub action_start_gate: Option<Arc<dyn action::ActionStartGate>>,
    /// The gate a backup export passes before it checks each document, and
    /// tells when its task ends. `None` lets every check run.
    pub backup_export_gate: Option<Arc<dyn crate::backup::ExportGate>>,
    /// The gate explicit transaction commits pass before they are handed to
    /// their owner. `None` lets every commit run.
    pub commit_gate: Option<Arc<dyn crate::txn::commit_gate::CommitGate>>,
    /// Documents an index backfill may index in one transaction. `None` uses
    /// the built-in page size.
    pub backfill_batch_size: Option<usize>,
    /// How long the node commits no write before it compacts its store. `None`
    /// is [`DEFAULT_COMPACT_IDLE_AFTER`]; zero turns idle compaction off.
    pub compact_idle_after: Option<std::time::Duration>,
    /// The soft deadline a clean close checks before each compaction slice. `None` is
    /// [`DEFAULT_COMPACT_ON_CLOSE_BUDGET`]; zero turns it off.
    pub compact_on_close_budget: Option<std::time::Duration>,
    /// The steady-state bytes vector indexes may keep in memory between
    /// searches, across every index on the node. `None` is
    /// [`DEFAULT_VECTOR_MEMORY_BUDGET`](crate::index::vector::budget::DEFAULT_VECTOR_MEMORY_BUDGET).
    pub vector_memory_budget: Option<u64>,
    /// The most blocks of one document history a merge takes in one go, the
    /// node's `max_merge_depth`; a longer one merges in turns. `None` is
    /// [`DEFAULT_MAX_MERGE_DEPTH`](crate::merge::DEFAULT_MAX_MERGE_DEPTH).
    pub max_merge_depth: Option<usize>,
    /// The `@chunk` cutters this node cuts with: the built-in text one, and
    /// those registered on the node builder. Every path that cuts or checks a
    /// field's chunks asks this set, so a node never cuts a field with another
    /// cutter than the one its definition names.
    pub cutters: chunk_split::split::Cutters,
    /// The bytes one DiskANN merge transaction may stage. `None` is
    /// [`MERGE_TXN_BYTES`](crate::index::vector::engine::diskann::MERGE_TXN_BYTES).
    pub vector_merge_budget: Option<u64>,
    /// The threads one DiskANN merge runs on; what it commits does not depend
    /// on it.
    pub vector_merge_workers: VectorMergeWorkers,
    /// Development mode, the node's `development` option: only then does the
    /// database serve a dump, a backup import, or a lens read from a file on
    /// the node's disk, whatever the caller. A backup export needs it unless
    /// node access control is enabled, where the caller's `backup-export`
    /// permission decides instead. A store purge is the node's, and its gate
    /// reads the same option where the node is built.
    pub development: bool,
    /// The node's store backups (`defra.backup.store`). `None` refuses them
    /// as a node started without a backup directory.
    #[cfg(not(target_arch = "wasm32"))]
    pub store_backups: Option<Arc<storage::StoreBackups>>,
}

impl std::fmt::Debug for DbOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("DbOptions");
        debug
            .field("max_txn_retries", &self.max_txn_retries)
            .field("chunk_size", &self.chunk_size)
            .field(
                "node_identity",
                &self.node_identity.as_ref().map(|id| {
                    id.did()
                        .map(|d| d.to_string())
                        .unwrap_or_else(|_| "<invalid>".to_string())
                }),
            )
            .field("node_identity_did", &self.node_identity_did)
            .field("embedding_url", &self.embedding_url)
            .field("embedding_model", &self.embedding_model)
            .field(
                "embedding_api_key_configured",
                &!self.embedding_api_key.is_empty(),
            )
            .field("pool", &self.pool)
            .field("replication_filter", &self.replication_filter.is_some())
            .field("deferred_index_sweep", &self.deferred_index_sweep)
            .field("compact_idle_after", &self.compact_idle_after)
            .field("compact_on_close_budget", &self.compact_on_close_budget)
            .field("vector_index_sweep", &self.vector_index_sweep)
            .field("index_build_gate", &self.index_build_gate.is_some())
            .field("backup_export_gate", &self.backup_export_gate.is_some())
            .field("action_start_gate", &self.action_start_gate.is_some())
            .field("commit_gate", &self.commit_gate.is_some())
            .field("backfill_batch_size", &self.backfill_batch_size)
            .field("vector_memory_budget", &self.vector_memory_budget)
            .field("max_merge_depth", &self.max_merge_depth)
            .field("cutters", &self.cutters)
            .field("vector_merge_budget", &self.vector_merge_budget)
            .field("vector_merge_workers", &self.vector_merge_workers)
            .field("development", &self.development);
        #[cfg(not(target_arch = "wasm32"))]
        debug.field("store_backups", &self.store_backups.is_some());
        debug.finish()
    }
}

impl DbOptions {
    /// Creates new database options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the node identity for this database.
    pub fn with_node_identity(mut self, identity: RawIdentity) -> Self {
        self.node_identity = Some(Arc::new(identity));
        self
    }

    /// Sets the node identity from an Arc for this database.
    pub fn with_node_identity_arc(mut self, identity: Arc<RawIdentity>) -> Self {
        self.node_identity = Some(identity);
        self
    }

    /// Sets the DID of a node identity whose key this process does not hold:
    /// a node whose identity is a registered remote signer
    /// (`defra.backup.car.seal`).
    pub fn with_node_identity_did(mut self, did: impl Into<String>) -> Self {
        self.node_identity_did = Some(did.into());
        self
    }

    /// Sets the steady-state bytes vector indexes may keep in memory between
    /// searches.
    pub fn with_vector_memory_budget(mut self, bytes: u64) -> Self {
        self.vector_memory_budget = Some(bytes);
        self
    }

    /// The steady-state bytes vector indexes may keep in memory between
    /// searches.
    pub fn vector_memory_budget(&self) -> u64 {
        self.vector_memory_budget
            .unwrap_or(crate::index::vector::budget::DEFAULT_VECTOR_MEMORY_BUDGET)
    }

    /// Bounds the bytes one DiskANN merge transaction stages to `bytes`
    /// instead of
    /// [`MERGE_TXN_BYTES`](crate::index::vector::engine::diskann::MERGE_TXN_BYTES),
    /// so a test can make a small backlog take several merges.
    pub fn with_vector_merge_budget(mut self, bytes: u64) -> Self {
        self.vector_merge_budget = Some(bytes);
        self
    }

    /// Sets the threads one DiskANN merge runs on.
    pub fn with_vector_merge_workers(mut self, workers: VectorMergeWorkers) -> Self {
        self.vector_merge_workers = workers;
        self
    }

    /// Sets the maximum number of transaction retries.
    pub fn with_max_txn_retries(mut self, retries: u32) -> Self {
        self.max_txn_retries = Some(retries);
        self
    }

    /// Returns the maximum number of transaction retries.
    pub fn max_txn_retries(&self) -> u32 {
        self.max_txn_retries.unwrap_or(DEFAULT_MAX_TXN_RETRIES)
    }

    /// Runs the database in development mode, or not.
    pub fn with_development(mut self, development: bool) -> Self {
        self.development = development;
        self
    }

    /// Sets how often maintenance retries deferred indexes and owed reindexes.
    pub fn with_deferred_index_sweep(mut self, every: std::time::Duration) -> Self {
        self.deferred_index_sweep = Some(every);
        self
    }

    /// How often maintenance retries deferred indexes and owed reindexes.
    pub fn deferred_index_sweep(&self) -> std::time::Duration {
        self.deferred_index_sweep
            .unwrap_or(std::time::Duration::from_secs(5))
    }

    /// Sets how long the node commits no write before it compacts its store;
    /// zero turns idle compaction off.
    pub fn with_compact_idle_after(mut self, idle: std::time::Duration) -> Self {
        self.compact_idle_after = Some(idle);
        self
    }

    /// How long the node commits no write before it compacts its store, or
    /// `None` when idle compaction is off.
    pub fn compact_idle_after(&self) -> Option<std::time::Duration> {
        Some(
            self.compact_idle_after
                .unwrap_or(DEFAULT_COMPACT_IDLE_AFTER),
        )
        .filter(|d| !d.is_zero())
    }

    /// Sets the soft deadline a clean close checks before each compaction slice; zero turns
    /// it off.
    pub fn with_compact_on_close_budget(mut self, budget: std::time::Duration) -> Self {
        self.compact_on_close_budget = Some(budget);
        self
    }

    /// The soft deadline a clean close checks before each compaction slice, or `None` when
    /// it does not.
    pub fn compact_on_close_budget(&self) -> Option<std::time::Duration> {
        Some(
            self.compact_on_close_budget
                .unwrap_or(DEFAULT_COMPACT_ON_CLOSE_BUDGET),
        )
        .filter(|d| !d.is_zero())
    }

    /// Sets how often the vector index sweep looks for HNSW rebuilds and
    /// DiskANN merges.
    pub fn with_vector_index_sweep(mut self, every: std::time::Duration) -> Self {
        self.vector_index_sweep = Some(every);
        self
    }

    /// How often the vector index sweep looks for HNSW rebuilds and DiskANN
    /// merges. Zero disables the sweep.
    pub fn vector_index_sweep(&self) -> std::time::Duration {
        self.vector_index_sweep
            .unwrap_or(crate::index::vector::rebuild_task::DEFAULT_VECTOR_INDEX_SWEEP)
    }

    /// Replaces the `@chunk` cutters this node cuts with. The builder with
    /// which a node is assembled passes the set it registered, the text cutter
    /// included; a database opened with none cuts with `text` alone.
    pub fn with_cutters(mut self, cutters: chunk_split::split::Cutters) -> Self {
        self.cutters = cutters;
        self
    }

    /// The `@chunk` cutters this node cuts with.
    pub fn cutters(&self) -> &chunk_split::split::Cutters {
        &self.cutters
    }

    /// Asks `filter` whether to keep each replicated document.
    pub fn with_replication_filter(
        mut self,
        filter: Arc<dyn crate::replication_filter::ReplicationFilter>,
    ) -> Self {
        self.replication_filter = Some(filter);
        self
    }

    /// Holds every index backfill at `gate` before each of its batches.
    pub fn with_index_build_gate(
        mut self,
        gate: Arc<dyn crate::index::build_gate::IndexBuildGate>,
    ) -> Self {
        self.index_build_gate = Some(gate);
        self
    }

    /// Holds every backup export's check at `gate` before each document, and
    /// tells it when each export's task ends.
    pub fn with_backup_export_gate(mut self, gate: Arc<dyn crate::backup::ExportGate>) -> Self {
        self.backup_export_gate = Some(gate);
        self
    }

    /// Serves store backups through `backups` (`defra.backup.store`).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_store_backups(mut self, backups: Arc<storage::StoreBackups>) -> Self {
        self.store_backups = Some(backups);
        self
    }

    /// Holds collection actions at `gate` after their start records commit.
    pub fn with_action_start_gate(mut self, gate: Arc<dyn action::ActionStartGate>) -> Self {
        self.action_start_gate = Some(gate);
        self
    }

    /// Holds every explicit transaction commit at `gate` before it is handed
    /// to its owner.
    pub fn with_commit_gate(mut self, gate: Arc<dyn crate::txn::commit_gate::CommitGate>) -> Self {
        self.commit_gate = Some(gate);
        self
    }

    /// Indexes at most `docs` documents per backfill transaction.
    pub fn with_backfill_batch_docs(mut self, docs: usize) -> Self {
        self.backfill_batch_size = Some(docs.max(1));
        self
    }

    /// Documents an index backfill may index in one transaction.
    pub(crate) fn backfill_batch_docs(&self) -> usize {
        self.backfill_batch_size.unwrap_or(BACKFILL_BATCH_DOCS)
    }

    /// The engine retry policy every write of this database runs under.
    pub fn retry_options(&self) -> storage::corekv::RetryOptions {
        storage::corekv::engine_retry_options(self.max_txn_retries())
    }

    /// Sets the most blocks of one document history a merge takes in one go.
    pub fn with_max_merge_depth(mut self, depth: usize) -> Self {
        self.max_merge_depth = Some(depth);
        self
    }

    /// The most blocks of one document history a merge takes in one go.
    pub fn max_merge_depth(&self) -> usize {
        self.max_merge_depth
            .unwrap_or(crate::merge::DEFAULT_MAX_MERGE_DEPTH)
    }

    /// Sets the chunk size for large values.
    pub fn with_chunk_size(mut self, size: usize) -> Self {
        self.chunk_size = Some(size);
        self
    }

    /// Sets the fallback embedding base URL.
    pub fn with_embedding_url(mut self, url: impl Into<String>) -> Self {
        self.embedding_url = url.into();
        self
    }

    /// Sets the fallback embedding model name.
    pub fn with_embedding_model(mut self, model: impl Into<String>) -> Self {
        self.embedding_model = model.into();
        self
    }

    /// Sets the resolved embedding API key value.
    pub fn with_embedding_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.embedding_api_key = api_key.into();
        self
    }

    /// Runs the database's work on `pool`, the pool its store was placed on.
    pub fn with_pool(mut self, pool: workers::Pool) -> Self {
        self.pool = Some(pool);
        self
    }

    /// Returns the embedding client configuration for this database.
    pub fn embedding_config(&self) -> EmbeddingClientConfig {
        EmbeddingClientConfig::new()
            .with_url(self.embedding_url.clone())
            .with_model(self.embedding_model.clone())
            .with_api_key(self.embedding_api_key.clone())
    }
}

/// The main DefraDB database struct.
///
/// This matches Go's DB struct in internal/db/db.go.
pub struct DB {
    /// The underlying store.
    store: Arc<DynStore>,
    /// Pieces and lists, over the same store.
    piece_store: storage::stores::piece_store::PieceStore,
    /// Options for this database instance.
    options: DbOptions,
    /// Counter for generating unique transaction IDs.
    txn_id_counter: AtomicU64,
    /// Generation of the committed migration graph.
    ///
    /// Lensed fetchers include this in their history-cache validity checks so
    /// registering another transform invalidates both positive and negative
    /// cached migration contexts, even when the active schema version does not
    /// change.
    migration_generation: AtomicU64,
    /// Whether the database has been closed.
    closed: AtomicBool,
    /// Set when the database starts to close, so work parked at a hook (an
    /// index build gate) stops waiting before the pool stops.
    closing: regolith::sync::Event,
    /// The close's ownership: 0 no close started, 1 a close runs, 2 the
    /// store is closed. A close dropped mid-run puts it back to 0 so a later
    /// caller finishes it.
    close_state: AtomicU8,
    /// Told when a close ends or a dropped one releases ownership.
    close_changed: regolith::sync::Notify,
    /// The DiskANN merges running on threads of their own, which a close
    /// stops and waits for before it closes the store.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) merge_threads: Arc<MergeThreads>,
    /// Commits whose caller stopped waiting, fenced until they land: every
    /// new transaction waits for them.
    commit_fences: Arc<crate::txn::fence::CommitFences>,
    /// In-memory collection cache (name -> Collection).
    pub(crate) collections: Arc<crate::collection::epoch::EpochedCollections>,
    /// Decoded collection definitions of one committed schema version, the
    /// view a read-only transaction, or one that changed no schema, answers
    /// from without reading a definition key
    /// (`crate::collection::views::SchemaViews`).
    pub(crate) schema_views: Arc<crate::collection::views::SchemaViews>,
    /// The collection versions the last view sync checks read.
    pub(crate) view_catalogue: Arc<crate::view::KeptCatalogue>,
    /// PQ codes of resident-codes DiskANN indexes, shared by every search.
    pub(crate) vector_codes: Arc<crate::index::vector::engine::diskann::CodeCaches>,
    /// Work commits owe, and how it stands (`crate::owed`).
    pub(crate) owed: crate::owed::Owed,
    /// The block backup imports running (`defra.orphan_gc.import`).
    pub(crate) import_turns: crate::backup::ImportTurns,
    pub(crate) reindex_settlements: crate::definition::migration::Settlements,
    document_projector: regolith::sync::OnceCell<Arc<crate::document_projection::BoundProjection>>,
    /// The actor and document ACP the installed projector was bound to.
    projection_binding: regolith::sync::OnceCell<ProjectionBinding>,
    /// Where the DID a replicated genesis may address comes from once the
    /// host follows the node's identity; without one, the projector's DID
    /// (`proofs/tla/GenesisReceiver.tla`).
    genesis_receiver: regolith::sync::Atom<Option<Arc<dyn crate::GenesisReceiver>>>,
    /// Event bus for subscription notifications.
    event_bus: Option<Arc<dyn Bus>>,
    /// Lens transform store for schema migrations: `committed_lenses`, as a
    /// [`TransformStore`]. Only [`Self::set_lens_store`] replaces either, and
    /// it replaces both, so they stay one store.
    lens_store: Arc<dyn TransformStore>,
    /// The same store, typed, for the commits that owe it a lens.
    committed_lenses: Arc<crate::definition::migration::committed_lenses::CommittedLensStore>,
    /// Pending migrations registered before their destination version exists.
    /// Maps dest_version_id -> (source_version_id, transform_id_string).
    pub(crate) pending_migrations: HopscotchMap<String, (String, String), RandomState>,
    /// Schema definition headstore: tracks latest CID and height per collection.
    /// Emulates Go's persistent headstore for CID computation during patching.
    /// Key: collection ID, Value: (sorted heads as CIDs, max height)
    pub(crate) schema_heads: Arc<HopscotchMap<String, (Vec<Cid>, u64), RandomState>>,
    /// Collection IDs whose last local version has been deleted.
    ///
    /// Go's collection repository forbids these immediately, including for
    /// transactions that started before the deletion committed.
    pub(crate) forbidden_collection_ids: Arc<HopscotchMap<String, (), RandomState>>,
    /// Policies activated by a binding whose cache publication is still in
    /// flight. A committed binding must be visible to read authorization before
    /// its new collection entry replaces the policy-less cached version.
    pub(crate) binding_policies: Arc<HopscotchMap<String, schema::PolicyDescription, RandomState>>,
    /// Optional KMS service. When set, the document write path generates
    /// encrypted-field DEKs through the KMS (which persists them in its
    /// KeyStore for cross-peer serving) instead of inline-and-blockstore.
    /// Set once at node startup via [`DB::set_kms`].
    document_acp: regolith::sync::OnceCell<Arc<dyn acp::DocumentACP>>,
    kms: regolith::sync::OnceCell<std::sync::Arc<dyn kms::KmsService>>,
    /// Remote signatures and embeddings, each behind its own service.
    remote_inputs: crate::remote_inputs::RemoteInputs,
    /// Where the database's P2P work (pushes, replays, retries) runs its
    /// network waits: the node's network runtime. Set once at startup.
    #[cfg(feature = "p2p")]
    network: regolith::sync::OnceCell<p2p::network::Network>,
    /// Owning handle to the KMS durable blockstore. The KMS adapter
    /// (`DbEncBlockStore`) references this weakly to avoid the
    /// DB→KMS→`KeyStore`→adapter→blockstore→store Arc cycle that would pin the
    /// storage lock past node close (#976). Parking the owning `Arc` here means
    /// it shares the DB's lifetime — and its in-process block cache — and drops
    /// with the DB, releasing the lock. Set once at startup.
    kms_blockstore: regolith::sync::OnceCell<Arc<blockstore::DefraBlockstore>>,
    /// Optional NAC manager. When set and enabled, node-level operations are
    /// gated through [`DB::check_node_access`]. Set once at node startup via
    /// [`DB::set_nac_manager`]. When unset, all `check_node_access` calls are
    /// no-ops (NAC not configured).
    nac_manager: regolith::sync::OnceCell<std::sync::Arc<dyn NacManagerApi>>,
    /// What every transaction owes once it writes NAC tuples, built when the
    /// NAC manager is set.
    node_access_writes: regolith::sync::OnceCell<Arc<dyn datastore::NodeAccessWrites>>,
    /// The node's DAC policies, where `@policy` directives are checked when a
    /// collection is added. Unset, the node runs without document ACP.
    pub(crate) dac_policies: regolith::sync::OnceCell<Arc<crate::access::dac::DacPolicies>>,
    /// Collections an app has claimed and the validator governing their
    /// replicated composites. Set once, before replication starts.
    ///
    /// Held by value: every reader borrows it, and on wasm the validator is
    /// `?Send`, so wrapping it in an `Arc` would be an `Arc` over a value that
    /// is neither `Send` nor `Sync`.
    merge_governance: regolith::sync::OnceCell<crate::merge::governance::MergeGovernance>,
    /// Which replicated documents this node registers with a remote ACP
    /// provider. Set once, before replication starts.
    replica_registration: regolith::sync::OnceCell<Arc<crate::merge::ReplicaRegistration>>,
    /// Told about each composite a local write commits, so composites deferred
    /// awaiting what the write created are released.
    local_commit_release:
        regolith::sync::OnceCell<Arc<dyn crate::merge::governance::LocalCommitRelease>>,
    /// Weak reference to the replication stack's transaction broadcaster so
    /// schema-triggered derived writes (e.g. chunk embedding switches and
    /// merge-path late chunk replacements) broadcast their commits to peers.
    txn_broadcaster:
        regolith::sync::OnceCell<std::sync::Weak<dyn crate::event::emission::TxnBroadcaster>>,
    /// This node's P2P peer ID, which a backup's header names; unset on a
    /// node without P2P.
    peer_id: regolith::sync::OnceCell<String>,
    /// The engine's collection allocator has caught up with legacy metadata.
    pub(crate) collection_roots_initialized: regolith::sync::OnceCell<()>,
    /// Process-local document short-ID range allocator.
    doc_short_id_allocator: crate::docid::map::DocShortIdAllocator,
    /// Process-local claims for collection-wide actions.
    ///
    /// Persisted action statuses are observable lifecycle state, not locks: a
    /// process can exit while an action is in progress and leave that state
    /// behind. The registry provides cancellation-safe mutual exclusion for
    /// operations running in this database instance.
    pub active_actions: Arc<crate::database::action::ActionRegistry>,
    /// The live AddView ACP cleanups, by the collection object they own.
    pub(crate) view_acp_cleanup_events: HopscotchMap<String, Arc<ViewAcpCleanupClaim>, RandomState>,
    /// The view builds that run or wait in this process.
    pub(crate) view_builds: Arc<views::queue::BuildQueue>,
    /// The refreshes waiting on view-only peers' switches in this process.
    pub(crate) view_switches: Arc<views::switch_wait::SwitchWaits>,
    /// What runs switches' pulls, once the network edge has set it. Held
    /// weakly: the driver holds the database, and its owner, the peer, ends it.
    pub(crate) view_switch_driver:
        regolith::sync::Atom<Option<std::sync::Weak<dyn crate::view::ViewSwitchDriver>>>,
    /// Each view's last seen cause not to sync, so becoming ineligible logs once.
    pub(crate) view_sync_watch: views::eligibility::SyncWatch,
    /// What sends the view versions this node writes, once the network edge
    /// has set it.
    pub(crate) view_version_sender:
        regolith::sync::Atom<Option<Arc<dyn crate::view::ViewVersionSender>>>,
    /// Names one live ACP cleanup so stale durable claims cannot be mistaken
    /// for it.
    replication_runtime: Arc<replication::ReplicationRuntime>,
}

/// An owned write for callers that borrow the database and only need its
/// transaction namespaces. Each engine attempt gets fresh views and callbacks.
pub(crate) trait BasicWrite: MaybeSend + 'static {
    fn run(&mut self, txn: &BasicTxn) -> impl Future<Output = Result<()>> + MaybeSend;
}

#[derive(Clone)]
struct TxnBindings {
    projector: Option<Arc<crate::document_projection::BoundProjection>>,
    node_access_writes: Option<Arc<dyn datastore::NodeAccessWrites>>,
}

impl TxnBindings {
    fn install(self, txn: &mut BasicTxn) {
        if let Some(projector) = self.projector {
            txn.set_owner_context(projector);
        }
        if let Some(writes) = self.node_access_writes {
            txn.set_node_access_writes(writes);
        }
    }
}

struct BasicWriteAttempt<W> {
    work: W,
    crdts: storage::Crdts,
    bindings: TxnBindings,
}

impl<W> RetryAttemptFn for BasicWriteAttempt<W>
where
    W: BasicWrite,
{
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let io = retry.begin_attempt_io()?;
            let mut txn = BasicTxn::from_retry_attempt_io(io, 0, self.crdts.clone());
            self.bindings.clone().install(&mut txn);
            self.work
                .run(&txn)
                .await
                .map_err(crate::error::retry_io_error)?;
            let (io, callbacks) = txn
                .into_retry_attempt()
                .map_err(|error| crate::error::retry_io_error(error.into()))?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

/// The node's vector caches, all charged to the budget `options` names.
fn vector_codes(options: &DbOptions) -> Arc<crate::index::vector::engine::diskann::CodeCaches> {
    let budget = crate::index::vector::budget::MemoryBudget::new(options.vector_memory_budget());
    Arc::new(crate::index::vector::engine::diskann::CodeCaches::new(
        budget,
    ))
}

impl DB {
    /// Create a new database with the given store.
    ///
    /// This creates a DB with an empty collection cache. Use `open()` to
    /// load existing collections from the store.
    pub fn new<S>(store: S) -> Result<Self>
    where
        S: Store + 'static,
    {
        Self::with_options(store, DbOptions::default())
    }

    /// Create a new database with the given store and options.
    ///
    /// This creates a DB with an empty collection cache. Use `open_with_options()`
    /// to load existing collections from the store.
    pub fn with_options<S>(store: S, options: DbOptions) -> Result<Self>
    where
        S: Store + 'static,
    {
        Self::from_dyn_with_options(Arc::new(DynStore::from_store(store)), options)
    }

    /// Open a database and load existing collections from the store.
    pub async fn open<S>(store: S) -> Result<Self>
    where
        S: Store + 'static,
    {
        Self::open_with_options(store, DbOptions::default()).await
    }

    /// Open a database with options and load existing collections from the store.
    pub async fn open_with_options<S>(store: S, options: DbOptions) -> Result<Self>
    where
        S: Store + 'static,
    {
        Self::with_options(store, options)?.opened().await
    }

    /// Create a new database from an Arc-wrapped store.
    ///
    /// Use this when you already have an `Arc<S>` and want to share
    /// the store between the database and other components (e.g., blockstore).
    ///
    /// Note: This creates a DB with an empty collection cache. Use `open_from_arc()`
    /// to load existing collections from the store.
    ///
    /// **Warning:** When multiple DB instances share a store via `from_arc()`,
    /// transaction IDs may collide if both instances create transactions concurrently.
    /// This is acceptable for read-heavy workloads but may cause issues with
    /// concurrent writes from multiple DB instances.
    pub fn from_arc<S>(store: Arc<S>) -> Result<Self>
    where
        S: Store + 'static,
    {
        Self::from_arc_with_options(store, DbOptions::default())
    }

    /// Create a new database from an Arc-wrapped store with options.
    ///
    /// **Warning:** When multiple DB instances share a store via `from_arc()`,
    /// transaction IDs may collide if both instances create transactions concurrently.
    pub fn from_arc_with_options<S>(store: Arc<S>, options: DbOptions) -> Result<Self>
    where
        S: Store + 'static,
    {
        Self::from_dyn_with_options(DynStore::into_dyn_arc(store), options)
    }

    fn from_dyn_with_options(store: Arc<DynStore>, options: DbOptions) -> Result<Self> {
        let committed_lenses = Self::create_lens_store(options.pool.as_ref())?;
        let lens_store: Arc<dyn TransformStore> = committed_lenses.clone();
        let piece_store = storage::stores::piece_store::PieceStore::from_dyn(
            (*store).clone(),
            options.retry_options(),
        )?;
        Ok(Self {
            collection_roots_initialized: regolith::sync::OnceCell::new(),
            doc_short_id_allocator: crate::docid::map::DocShortIdAllocator::new(store.clone()),
            store,
            piece_store,
            vector_codes: vector_codes(&options),
            options,
            txn_id_counter: AtomicU64::new(0),
            migration_generation: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            closing: regolith::sync::Event::new(),
            close_state: AtomicU8::new(0),
            close_changed: regolith::sync::Notify::new(),
            #[cfg(not(target_arch = "wasm32"))]
            merge_threads: Arc::default(),
            commit_fences: Arc::default(),
            owed: Default::default(),
            import_turns: Default::default(),
            reindex_settlements: Default::default(),
            collections: Arc::new(crate::collection::epoch::EpochedCollections::new(
                crate::collection::CollectionMap::default(),
            )),
            schema_views: Arc::new(crate::collection::views::SchemaViews::new()),
            view_catalogue: Arc::new(regolith::sync::Atom::new(None)),
            document_projector: regolith::sync::OnceCell::new(),
            projection_binding: regolith::sync::OnceCell::new(),
            genesis_receiver: regolith::sync::Atom::new(None),
            event_bus: None,
            lens_store,
            committed_lenses,
            pending_migrations: HopscotchMap::with_hasher(RandomState::default()),
            schema_heads: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            forbidden_collection_ids: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            binding_policies: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            document_acp: regolith::sync::OnceCell::new(),
            kms: regolith::sync::OnceCell::new(),
            remote_inputs: Default::default(),
            #[cfg(feature = "p2p")]
            network: regolith::sync::OnceCell::new(),
            kms_blockstore: regolith::sync::OnceCell::new(),
            nac_manager: regolith::sync::OnceCell::new(),
            node_access_writes: regolith::sync::OnceCell::new(),
            dac_policies: regolith::sync::OnceCell::new(),
            merge_governance: regolith::sync::OnceCell::new(),
            replica_registration: regolith::sync::OnceCell::new(),
            local_commit_release: regolith::sync::OnceCell::new(),
            txn_broadcaster: regolith::sync::OnceCell::new(),
            peer_id: regolith::sync::OnceCell::new(),
            active_actions: Arc::new(crate::database::action::ActionRegistry::default()),
            view_acp_cleanup_events: HopscotchMap::with_hasher(RandomState::default()),
            view_builds: views::queue::BuildQueue::new(),
            view_switches: views::switch_wait::SwitchWaits::new(),
            view_switch_driver: regolith::sync::Atom::new(None),
            view_sync_watch: views::eligibility::SyncWatch::default(),
            view_version_sender: regolith::sync::Atom::new(None),
            replication_runtime: Arc::default(),
        })
    }

    /// Open a database from an Arc-wrapped store and load existing collections.
    ///
    /// Use this when you already have an `Arc<S>` and want to share
    /// the store between the database and other components (e.g., blockstore),
    /// while also loading existing collections from the store.
    pub async fn open_from_arc<S>(store: Arc<S>) -> Result<Self>
    where
        S: Store + 'static,
    {
        Self::open_from_arc_with_options(store, DbOptions::default()).await
    }

    /// Open a database from an Arc-wrapped store with options and load existing collections.
    ///
    /// Index backfills a restart interrupted are not resumed here: a node
    /// resumes them with [`Self::start_resumed_index_backfills`] once it has
    /// the database.
    pub async fn open_from_arc_with_options<S>(store: Arc<S>, options: DbOptions) -> Result<Self>
    where
        S: Store + 'static,
    {
        Self::from_arc_with_options(store, options)?.opened().await
    }

    /// Runs [`Self::finish_open`] on the database's worker pool, where its
    /// reads and commits belong, and hands the database back.
    async fn opened(self) -> Result<Self> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let pool = self.options.pool.clone();
            workers::run_on(
                pool.as_ref(),
                workers::Target::LeastLoaded,
                move || async move { self.finish_open().await.map(|()| self) },
            )
            .await
            .map_err(Error::OpenOffPool)?
        }
        // A browser's one worker is the page's thread: the open runs where
        // it is asked for.
        #[cfg(target_arch = "wasm32")]
        {
            self.finish_open().await?;
            Ok(self)
        }
    }

    /// The startup sequence every open path runs once the store is attached.
    ///
    /// There are two ways in, taking a store and taking an `Arc` of one, and
    /// they have to do the same work: a step added to only one of them runs for
    /// half the callers.
    async fn finish_open(&self) -> Result<()> {
        self.check_stored_crdts().await?;
        self.load_collections().await?;
        // Before any migration or recovery can rewrite an incompatible store,
        // decide whether this build can read its index keys at all.
        self.check_index_format().await?;
        self.recover_view_acp_cleanup_claims().await?;
        self.initialize_collection_roots().await?;
        self.initialize_migrations().await?;
        self.migrate_document_parts().await?;
        crate::definition::version_index_repair::repair_orphaned_collection_version_indexes(self)
            .await?;
        // Counters need the part IDs migrate_document_parts assigns to older collections.
        self.maybe_migrate_counter_accumulators().await?;
        // Before the backfills resume, so one a crash stopped under the other way of
        // keeping its index is rebuilt whole (`proofs/tla/DeferredIndexMode.tla`).
        self.migrate_index_format().await?;
        self.resume_index_drops().await?;
        self.resume_vector_epoch_cleanups().await?;
        // Interrupted backfills resume once the database is up
        // (DB::start_resumed_index_backfills): an open that waited for them
        // would wait on a build held at a gate only its caller can open.
        // Reindexes owed by schema changes a crash or a failure left unsettled.
        self.settle_owed_reindexes_after_commit().await;
        // The first look logs nothing, so it is taken before any definition can change.
        self.observe_view_sync().await;
        Ok(())
    }

    /// Set the event bus for subscription notifications.
    ///
    /// When an event bus is set, document mutations (create, update, delete)
    /// will emit update events that can be received by subscribers.
    pub fn set_event_bus(&mut self, bus: Arc<dyn Bus>) {
        self.event_bus = Some(bus);
    }

    /// Get a reference to the event bus, if configured.
    pub fn event_bus(&self) -> Option<&Arc<dyn Bus>> {
        self.event_bus.as_ref()
    }

    /// Allocate a globally unique document short ID.
    pub async fn next_doc_short_id(&self) -> Result<u64> {
        self.doc_short_id_allocator.next().await
    }

    /// Reserve a process-independent upper fence for index backfill.
    ///
    /// A DB handle's cached short-ID range is not a global high-water mark:
    /// another handle may already have reserved and used a later range. A
    /// single global allocation gives backfill a fence above every ID handed
    /// out before this call. The reserved ID is intentionally left unused.
    pub(crate) async fn reserve_doc_short_id_fence(&self) -> Result<u64> {
        storage::stores::Systemstore::new(self.store.clone())
            .allocate(
                &storage::keys::doc_id_index::DocShortIDSequenceKey::new().bytes(),
                1,
            )
            .await
            .map(|range| range.start)
            .map_err(Error::Storage)
    }

    /// Resolve a document short ID or allocate and stage a new mapping.
    pub async fn resolve_or_allocate_doc_short_id(
        &self,
        systemstore: &datastore::NamespaceView,
        collection_short_id: u32,
        doc_id: &str,
    ) -> Result<u64> {
        if let Some(short_id) =
            crate::docid::map::get_doc_short_id(systemstore, collection_short_id, doc_id).await?
        {
            return Ok(short_id);
        }

        let short_id = self.next_doc_short_id().await?;
        crate::docid::map::set_doc_id_mapping(systemstore, collection_short_id, short_id, doc_id)
            .await?;
        Ok(short_id)
    }

    /// The epoch of the committed collection set: advances on every swap of
    /// the process-wide collection cache, so an unchanged value proves the
    /// set of collections a query sees is unchanged. Introspection keys its
    /// built-schema cache on it.
    pub fn schema_epoch(&self) -> u64 {
        self.collections.epoch()
    }

    /// Return the generation of the committed migration graph.
    pub fn migration_generation(&self) -> u64 {
        self.migration_generation.load(Ordering::Acquire)
    }

    /// Invalidate migration-history caches after a migration commit.
    pub(crate) fn bump_migration_generation(&self) {
        self.migration_generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Install the node's document authorization provider before serving
    /// mutations. A non-transactional provider is gated by the registrations
    /// creates owe it (see [`acp::ExternalDocumentAcp`]) unless it already is.
    pub fn set_document_acp(&self, provider: Arc<dyn acp::DocumentACP>) {
        let provider: Arc<dyn acp::DocumentACP> =
            if provider.supports_transactions() || provider.settles_owed_registrations() {
                provider
            } else {
                Arc::new(acp::ExternalDocumentAcp::new(
                    provider,
                    Arc::clone(&self.store),
                ))
            };
        let _ = self.document_acp.set(provider);
    }

    pub fn document_acp(&self) -> Option<&Arc<dyn acp::DocumentACP>> {
        self.document_acp.get()
    }

    /// Whether a document `context` creates in a collection of `schema`
    /// states in its first block that it has no owner: the collection is
    /// under a policy, the node is in Vera mode, the request names nobody
    /// who would own the document, and the block is signed. The node's peers
    /// then take the document as public instead of waiting for a
    /// registration that never comes (`acp::unowned`).
    pub(crate) fn states_no_owner(
        &self,
        schema: &schema::CollectionVersion,
        context: &defra_core::RequestContext,
    ) -> bool {
        schema.policy.is_some()
            && context.creator().is_none()
            && context.signing().is_some()
            && self.document_acp().is_some_and(|acp| acp.vera_mode())
    }

    /// Install the KMS service. First call wins (OnceCell); subsequent calls
    /// are silently discarded. Called once at node startup.
    /// True when no process-local action claim is held.
    pub fn has_no_active_actions(&self) -> bool {
        self.active_actions.is_empty()
    }

    /// Get a reference to the lens transform store.
    ///
    /// The lens store manages schema migration transforms that can be applied
    /// when documents are fetched from older schema versions.
    pub fn lens_store(&self) -> &Arc<dyn TransformStore> {
        &self.lens_store
    }

    /// The lens store, typed, for the commits that owe it a lens.
    pub(crate) fn committed_lenses(
        &self,
    ) -> &Arc<crate::definition::migration::committed_lenses::CommittedLensStore> {
        &self.committed_lenses
    }

    /// Replace the transform store backing lens migrations.
    pub fn set_lens_store(&mut self, store: Arc<dyn TransformStore>) {
        self.committed_lenses =
            crate::definition::migration::committed_lenses::CommittedLensStore::wrap(store);
        self.lens_store = self.committed_lenses.clone();
    }

    pub fn set_kms(&self, kms: std::sync::Arc<dyn kms::KmsService>) {
        let _ = self.kms.set(kms);
    }

    /// Get the KMS service, if one has been installed.
    pub fn kms(&self) -> Option<std::sync::Arc<dyn kms::KmsService>> {
        self.kms.get().cloned()
    }

    /// Runs the database's remote inputs (signatures, embeddings) and the
    /// network waits of its P2P work on the node's network runtime. Set once
    /// at startup, before the first write that needs one; without it
    /// signatures run in the caller's task, embeddings on the process's
    /// on-demand network runtime, and P2P work is refused
    /// ([`Error::NetworkNotSet`]).
    pub fn set_network(&self, edge: edge::Edge) {
        #[cfg(feature = "p2p")]
        let already_set = self
            .network
            .set(p2p::network::Network::on(edge.clone()))
            .is_err();
        #[cfg(not(feature = "p2p"))]
        let already_set = false;
        if !self.remote_inputs.set_edge(edge) || already_set {
            tracing::warn!("the database's network runtime was already set; keeping the first");
        }
    }

    /// Where the database's P2P work runs its network waits: the runtime
    /// [`set_network`](Self::set_network) set.
    #[cfg(feature = "p2p")]
    pub fn network(&self) -> Result<p2p::network::Network> {
        self.network.get().cloned().ok_or(Error::NetworkNotSet)
    }

    pub(crate) fn remote_inputs(&self) -> &crate::remote_inputs::RemoteInputs {
        &self.remote_inputs
    }

    /// Install the NAC manager. First call wins (OnceCell); subsequent calls
    /// are silently discarded. Called once at node startup. When unset, all
    /// `check_node_access` calls are no-ops (NAC not configured).
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn set_nac_manager(&self, nac: std::sync::Arc<dyn NacManagerApi>) {
        if self.nac_manager.set(Arc::clone(&nac)).is_ok() {
            let _ = self
                .node_access_writes
                .set(Arc::new(crate::nac::EdgeRefreshOwed(nac)));
        }
    }

    /// Install app merge governance. First call wins; install it before any
    /// replication starts so no composite of a governed collection (one
    /// claimed by name, or, with a validator, one that declares a governance
    /// root and carries no `@policy`) merges ungoverned.
    pub fn set_merge_governance(&self, governance: crate::merge::governance::MergeGovernance) {
        let _ = self.merge_governance.set(governance);
    }

    pub fn merge_governance(&self) -> Option<&crate::merge::governance::MergeGovernance> {
        self.merge_governance.get()
    }

    /// Register replicated documents of the listed collections with a remote
    /// ACP provider ([`crate::merge::replica`]). First call wins; set it
    /// before the merge handler is built.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn set_replica_registration(&self, registration: crate::merge::ReplicaRegistration) {
        let _ = self.replica_registration.set(Arc::new(registration));
    }

    pub fn replica_registration(&self) -> Option<&Arc<crate::merge::ReplicaRegistration>> {
        self.replica_registration.get()
    }

    /// Install the hook that releases deferred composites awaiting what a
    /// local write creates. First call wins.
    pub fn set_local_commit_release(
        &self,
        release: Arc<dyn crate::merge::governance::LocalCommitRelease>,
    ) {
        let _ = self.local_commit_release.set(release);
    }

    pub(crate) fn local_commit_release(
        &self,
    ) -> Option<&Arc<dyn crate::merge::governance::LocalCommitRelease>> {
        self.local_commit_release.get()
    }

    /// Install the replication broadcaster weakly so schema-driven derived
    /// writes can broadcast to peers without creating an `Arc` cycle.
    pub fn set_txn_broadcaster(
        &self,
        broadcaster: &Arc<dyn crate::event::emission::TxnBroadcaster>,
    ) {
        let _ = self.txn_broadcaster.set(Arc::downgrade(broadcaster));
    }

    /// Record this node's P2P peer ID; the first one set is kept.
    pub fn set_peer_id(&self, peer_id: String) {
        let _ = self.peer_id.set(peer_id);
    }

    /// This node's P2P peer ID, empty on a node without P2P.
    pub fn peer_id(&self) -> &str {
        self.peer_id.get().map(String::as_str).unwrap_or_default()
    }

    /// Upgrade the installed transaction broadcaster, if replication is active.
    pub(crate) fn txn_broadcaster(
        &self,
    ) -> Option<Arc<dyn crate::event::emission::TxnBroadcaster>> {
        self.txn_broadcaster
            .get()
            .and_then(std::sync::Weak::upgrade)
    }

    /// Get the NAC manager, if one has been installed.
    pub fn nac_manager(&self) -> Option<std::sync::Arc<dyn NacManagerApi>> {
        self.nac_manager.get().cloned()
    }

    /// Park the KMS durable blockstore on the DB so its owning `Arc` shares the
    /// DB's lifetime (and block cache) without forming a lock-pinning cycle
    /// (#976). First call wins. Returns the stored handle (the just-set one, or
    /// the existing one if already set) so the caller can build a `Weak` from
    /// the canonical instance.
    pub fn set_kms_blockstore(
        &self,
        blockstore: Arc<blockstore::DefraBlockstore>,
    ) -> Arc<blockstore::DefraBlockstore> {
        let _ = self.kms_blockstore.set(blockstore);
        self.kms_blockstore
            .get()
            .expect("kms_blockstore set above")
            .clone()
    }

    /// Where commits whose caller stopped waiting are fenced until they land.
    pub(crate) fn commit_fences(&self) -> &Arc<crate::txn::fence::CommitFences> {
        &self.commit_fences
    }

    /// Get the next transaction ID.
    fn next_txn_id(&self) -> u64 {
        self.txn_id_counter.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Create a new transaction.
    ///
    /// If `readonly` is true, the transaction cannot perform writes.
    /// Returns `Error::DatabaseClosed` if the database has been closed.
    pub async fn new_txn(&self, readonly: bool) -> Result<DbTxn> {
        self.new_txn_except(readonly, None).await
    }

    /// Creates a transaction from work running after `token`'s commit is
    /// durable. It waits for every landing commit except that one.
    pub(crate) async fn new_txn_after_commit(
        &self,
        readonly: bool,
        token: &crate::txn::fence::CommitToken,
    ) -> Result<DbTxn> {
        self.new_txn_except(readonly, Some(token)).await
    }

    /// A write transaction whose reads and commit block the calling thread,
    /// for a merge on a thread of its own.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn new_blocking_txn(&self) -> Result<DbTxn> {
        self.ready_to_begin().await?;
        let id = self.next_txn_id();
        let txn = self
            .store
            .new_blocking_txn()
            .await
            .map_err(Error::Storage)?;
        let basic_txn = BasicTxn::from_txn(txn, id, false, self.store.crdts().clone());
        Ok(self.new_db_txn(basic_txn).on_store(Arc::clone(&self.store)))
    }

    async fn new_txn_except(
        &self,
        readonly: bool,
        token: Option<&crate::txn::fence::CommitToken>,
    ) -> Result<DbTxn> {
        self.ready_to_begin_except(token).await?;
        let id = self.next_txn_id();
        let basic_txn = BasicTxn::new(&*self.store, id, readonly)
            .await
            .map_err(Error::from)?;
        Ok(self.new_db_txn(basic_txn).on_store(Arc::clone(&self.store)))
    }

    /// Wait until what begins now may begin.
    pub(crate) async fn ready_to_begin(&self) -> Result<()> {
        self.ready_to_begin_except(None).await
    }

    async fn ready_to_begin_except(
        &self,
        token: Option<&crate::txn::fence::CommitToken>,
    ) -> Result<()> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(Error::DatabaseClosed);
        }
        // A commit whose caller stopped waiting may still be landing; what
        // begins now must see it.
        if self.commit_fences.any() {
            self.commit_fences.cleared_except(token).await;
        }
        Ok(())
    }

    /// Runs `read` against a read-only transaction lent to it, then discards
    /// the transaction. `read` gets the transaction by value and must drop
    /// every handle it made of it before it returns.
    pub(crate) async fn read_lent<T, F, Fut>(&self, read: F) -> Result<T>
    where
        F: ReadLentCallback<T, Fut>,
        Fut: Future<Output = T>,
    {
        let txn = Arc::new(self.new_txn(true).await?);
        let output = read(Arc::clone(&txn)).await;
        match crate::txn::reclaim(txn).map(crate::txn::DbTxn::discard) {
            Ok(Ok(())) => {}
            Ok(Err(error)) | Err(error) => {
                tracing::warn!(%error, "failed to discard a read-only transaction");
            }
        }
        Ok(output)
    }

    fn txn_bindings(&self) -> TxnBindings {
        TxnBindings {
            projector: self.document_projector.get().cloned(),
            node_access_writes: self.node_access_writes.get().cloned(),
        }
    }

    pub(crate) async fn transact_basic<W>(&self, work: W) -> Result<()>
    where
        W: BasicWrite,
    {
        self.ready_to_begin().await?;
        let attempt = BasicWriteAttempt {
            work,
            crdts: self.crdts().clone(),
            bindings: self.txn_bindings(),
        };
        transact(
            &**self.store(),
            self.options().retry_options(),
            None,
            Box::new(attempt),
        )
        .await
        .map_err(|error| match error.downcast_abort::<Error>() {
            Ok(error) => error,
            Err(error) => Error::Storage(error.into_storage()),
        })
    }

    /// Wraps a BasicTxn created by a storage-owned retry attempt while keeping
    /// database-scoped caches shared with ordinary transactions.
    pub(crate) fn new_db_txn(&self, mut basic_txn: BasicTxn) -> DbTxn {
        self.txn_bindings().install(&mut basic_txn);
        DbTxn::of_database(basic_txn, self.vector_codes.clone())
            .with_shared_collections(Arc::clone(&self.collections))
            .with_owed_requests(self.owed.requests.clone())
    }

    /// Install a trusted host projection before the database serves requests.
    pub fn set_document_projector(
        self: &Arc<Self>,
        projector: Arc<dyn crate::DocumentMutationProjector>,
        document_acp: Arc<dyn acp::DocumentACP>,
        node_did: identity::Did,
    ) -> Result<()> {
        let (bound_did, bound_acp) = (node_did.clone(), Arc::clone(&document_acp));
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let bound: Arc<crate::document_projection::BoundProjection> =
            Arc::new(crate::document_projection::BoundProjection::new(
                projector,
                document_acp,
                node_did,
                Arc::downgrade(self),
            ));
        self.document_projector
            .set(bound)
            .map_err(|_| Error::Other("document projector already installed".into()))?;
        // Set once with the projector, so they cannot disagree.
        let _ = self.projection_binding.set(ProjectionBinding {
            node_did: bound_did,
            document_acp: bound_acp,
        });
        Ok(())
    }

    /// Take the DID a replicated genesis must address from `receiver` from
    /// now on, so it follows the host's own record of the node's identity:
    /// one value, read by the merge and by the host alike.
    pub fn follow_genesis_receiver(&self, receiver: Arc<dyn crate::GenesisReceiver>) {
        self.genesis_receiver.store(Some(receiver));
    }

    /// The DID a replicated genesis must address to grant this node its
    /// initial reader, read once per merge attempt: the followed receiver's,
    /// or else the projector's.
    pub(crate) fn genesis_receiver(&self) -> Option<identity::Did> {
        match self.genesis_receiver.load_clone() {
            Some(receiver) => receiver.receiver_did(),
            None => self
                .projection_binding()
                .map(|binding| binding.node_did.clone()),
        }
    }

    /// Answer a wave of the projector's remote inputs at the network edge, as
    /// `context`'s acting identity, keeping prepared authorities in `memo`
    /// for the next attempt.
    pub async fn resolve_projection_inputs(
        &self,
        context: &defra_core::RequestContext,
        memo: &query::prepared::PreparedInputMemo,
        wave: Vec<query::prepared::PreparedInputRequest>,
    ) -> Result<Vec<Arc<[u8]>>> {
        crate::write::prepare::resolve_inputs_with_projection(self, context, memo, wave)
            .await
            .map_err(Error::QueryBoundary)
    }

    /// The actor and document ACP the installed projector acts with: what
    /// its prepared inputs are resolved through, whatever the database's own
    /// identity and document ACP are.
    pub(crate) fn projection_binding(&self) -> Option<&ProjectionBinding> {
        self.projection_binding.get()
    }

    /// Reconcile a trusted projection before exposing the node to requests.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub async fn reconcile_document_projector(&self) -> Result<()> {
        let Some(projector) = self.document_projector.get() else {
            return Ok(());
        };
        if !projector.projector.projects_documents() {
            return Ok(());
        }
        // Actorless: the projection and its prepared inputs act as the node
        // the projector was bound to.
        let context = defra_core::RequestContext::default();
        let inputs = query::prepared::PreparedInputMemo::default();
        loop {
            let txn = self.new_txn(false).await?;
            let result = {
                let view = txn
                    .datastore()?
                    .with_projection_context(&context)
                    .with_projection_inputs(Arc::new(crate::txn::ProjectionInputs(inputs.clone())));
                projector.reconcile(&view).await
            };
            match result {
                Ok(()) => return txn.commit().await,
                Err(Error::Storage(storage::Error::ProjectionAcpInput(request))) => {
                    txn.discard()?;
                    let request = query::prepared::PreparedInputRequest::new(
                        query::prepared::PreparedInputKind::ProjectionAcp,
                        request.into_bytes(),
                    );
                    inputs
                        .answer_wave(&request, |wave| {
                            crate::write::prepare::resolve_inputs_with_projection(
                                self, &context, &inputs, wave,
                            )
                        })
                        .await
                        .map_err(|error| Error::Other(error.to_string()))?;
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub(crate) fn vector_codes(&self) -> &crate::index::vector::engine::diskann::CodeCaches {
        &self.vector_codes
    }

    /// The budget every vector index's in-memory caches on this database
    /// are charged to: its limit, and the bytes they hold now.
    pub fn vector_memory_budget(&self) -> &Arc<crate::index::vector::budget::MemoryBudget> {
        self.vector_codes.budget()
    }

    /// Drops this node's in-memory caches of an index, once its drop has
    /// committed.
    pub fn evict_index_caches(&self, collection_short_id: u32, index_id: u32) {
        self.vector_codes.evict(collection_short_id, index_id);
        self.owed
            .requests
            .backlogs()
            .forget(collection_short_id, index_id);
    }

    /// The pending counts of this database's deferred vector indexes.
    pub fn vector_backlogs(&self) -> &crate::index::vector::pending::Backlogs {
        self.owed.requests.backlogs()
    }

    /// Execute a function within a transaction.
    ///
    /// If the function returns Ok, the transaction is committed.
    /// If the function returns Err, the transaction is discarded.
    pub async fn with_txn<F, T>(&self, readonly: bool, f: F) -> Result<T>
    where
        F: WithTxnCallback<T>,
    {
        let txn = self.new_txn(readonly).await?;
        match f(&txn) {
            Ok(value) => {
                txn.commit().await?;
                Ok(value)
            }
            Err(error) => Err(discard_txn_on_error(
                txn,
                error,
                "Transaction discard failed after operation error",
            )),
        }
    }

    /// Execute an async function within a transaction.
    ///
    /// If the function returns Ok, the transaction is committed.
    /// If the function returns Err, the transaction is discarded.
    pub async fn with_txn_async<F, Fut, T>(&self, readonly: bool, f: F) -> Result<T>
    where
        F: WithTxnAsyncCallback<Fut, T>,
        Fut: Future<Output = (DbTxn, Result<T>)>,
    {
        let txn = self.new_txn(readonly).await?;
        let (txn, result) = f(txn).await;
        match result {
            Ok(value) => {
                txn.commit().await?;
                Ok(value)
            }
            Err(error) => Err(discard_txn_on_error(
                txn,
                error,
                "Transaction discard failed after async operation error",
            )),
        }
    }

    /// Close the database.
    ///
    /// After closing, any attempt to create new transactions will return
    /// `Error::DatabaseClosed`. Matches Go's close-guard behavior (PR #4435).
    /// Closes the database, in the one shutdown order: new transactions are
    /// refused, the pool finishes the work it admitted and stops (within its
    /// shutdown deadline), then the store closes. Called on a worker, the
    /// pool is left to its owner: a worker cannot wait for itself to stop.
    pub async fn close(&self) -> Result<()> {
        self.close_with(true).await
    }

    /// [`Self::close`] without the compaction a clean close runs, for a store
    /// that is about to be deleted.
    pub async fn close_without_compaction(&self) -> Result<()> {
        self.close_with(false).await
    }

    /// The one close: the first caller runs it, and a caller that comes while
    /// it runs waits for it to end instead of closing the store under it;
    /// once a close has succeeded, a later caller returns `Ok` without
    /// closing the store again. A close whose future is dropped mid-run, or
    /// that fails, releases ownership, so a later caller finishes where it
    /// left off and reaches the store. A caller that waited on a close that
    /// failed becomes the owner and runs the close again, so concurrent
    /// callers on a stuck store can each wait up to the store's close timeout
    /// in turn before returning their error. A caller on a worker does not
    /// wait: the close waits for the pool's workers to stop, and one of them
    /// waiting for the close would hold it up for the pool's whole shutdown
    /// deadline.
    async fn close_with(&self, compact: bool) -> Result<()> {
        self.closed.store(true, Ordering::SeqCst);
        self.closing.set();
        #[cfg(not(target_arch = "wasm32"))]
        self.merge_threads.close();
        loop {
            if self
                .close_state
                .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                let mut ends = EndsClose {
                    db: self,
                    finished: false,
                };
                let result = self.run_close(compact).await;
                ends.finished = true;
                self.close_state
                    .store(if result.is_ok() { 2 } else { 0 }, Ordering::SeqCst);
                self.close_changed.notify_waiters();
                return result;
            }
            if self.close_state.load(Ordering::SeqCst) == 2 {
                return Ok(());
            }
            if workers::on_worker() {
                return Ok(());
            }
            let changed = self.close_changed.notified();
            if self.close_state.load(Ordering::SeqCst) == 1 {
                changed.await;
            }
        }
    }

    /// The shutdown a close owner runs: the pool stops, the store compacts
    /// for close when asked, then the store closes.
    async fn run_close(&self, compact: bool) -> Result<()> {
        if let Some(pool) = &self.options.pool {
            match pool.stop().await {
                Ok(()) | Err(workers::Error::OnWorker) => {}
                Err(error) => {
                    tracing::warn!(%error, "the worker pool did not stop cleanly before the store closed");
                }
            }
        }
        // A merge thread holds the store until it ends, and the store's close
        // waits only for its transaction.
        #[cfg(not(target_arch = "wasm32"))]
        if !self.merge_threads_ended().await {
            tracing::warn!("a DiskANN merge thread did not stop before the store closed");
        }
        #[cfg(not(target_arch = "wasm32"))]
        if compact {
            self.compact_on_close().await;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = compact;
        self.store.close().await.map_err(Error::Storage)
    }

    /// Whether every merge thread has ended, waiting [`MERGE_THREADS_STOP`]
    /// at most. The database's pool is stopped by now, and a pool timer asked
    /// for off a worker would start the process's default pool, so a thread
    /// of its own keeps the deadline.
    #[cfg(not(target_arch = "wasm32"))]
    async fn merge_threads_ended(&self) -> bool {
        if !self.merge_threads.running() {
            return true;
        }
        let threads = Arc::clone(&self.merge_threads);
        let (report, ended) = futures::channel::oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name("diskann-close".into())
            .spawn(move || {
                let ended = workers::block_on_timeout(threads.ended(), MERGE_THREADS_STOP);
                let _ = report.send(ended.is_ok());
            });
        if spawned.is_ok() {
            return ended.await.unwrap_or(false);
        }
        // With no thread to be had, a worker keeps the deadline on its own
        // queue, and any other caller under it itself.
        if workers::on_worker() {
            workers::timeout(MERGE_THREADS_STOP, self.merge_threads.ended())
                .await
                .is_ok()
        } else {
            workers::block_on_timeout(self.merge_threads.ended(), MERGE_THREADS_STOP).is_ok()
        }
    }

    /// The threads a DiskANN merge runs on, and the pool that places them:
    /// `None` when it runs on the sweep's own worker.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn merge_pool(&self) -> Option<(usize, workers::Pool)> {
        let pool = self.resolve_pool().ok()?;
        let threads = self.options.vector_merge_workers.threads(pool.workers());
        (threads > 1).then_some((threads, pool))
    }

    /// The threads a DiskANN merge is set to run on.
    pub fn vector_merge_workers(&self) -> VectorMergeWorkers {
        self.options.vector_merge_workers
    }

    /// The pool this database's work runs on, when it was given one.
    pub fn pool(&self) -> Option<&workers::Pool> {
        self.options.pool.as_ref()
    }

    /// The node's store backups, when it was given them.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn store_backups(&self) -> Option<&Arc<storage::StoreBackups>> {
        self.options.store_backups.as_ref()
    }

    /// The pool this database's pool work runs on: its own, else the
    /// process's default pool ([`workers::default_pool`]).
    pub fn pool_or_default(&self) -> Result<workers::Pool> {
        Ok(self.resolve_pool()?)
    }

    pub(crate) fn resolve_pool(&self) -> workers::Result<workers::Pool> {
        self.options
            .pool
            .clone()
            .map_or_else(workers::default_pool, Ok)
    }

    /// Done once the database starts to close.
    pub(crate) fn closing(&self) -> regolith::sync::EventWait<'_> {
        self.closing.wait()
    }

    /// Returns true if the database has been closed.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Get a reference to the underlying store.
    pub fn store(&self) -> &Arc<DynStore> {
        &self.store
    }

    /// Get a reference to the store pieces and piece lists are written to.
    pub fn piece_store(&self) -> &storage::stores::piece_store::PieceStore {
        &self.piece_store
    }

    /// Runtime identity and notifications shared by this database's transports.
    pub fn replication_runtime(&self) -> &Arc<replication::ReplicationRuntime> {
        &self.replication_runtime
    }

    /// The CRDT types of this database's node, as its store merges by them.
    pub fn crdts(&self) -> &crdt::Crdts {
        self.store.crdts()
    }

    /// Get the database options.
    pub fn options(&self) -> &DbOptions {
        &self.options
    }

    /// The peerstore over this database's store, running its conflicts under
    /// the database's retry policy.
    pub fn peerstore(&self) -> storage::stores::Peerstore {
        storage::stores::Peerstore::new(self.store.clone())
            .with_max_txn_retries(self.options.max_txn_retries())
            .placed_on(self.pool())
    }

    /// Returns the node identity, if one was configured.
    ///
    /// The node identity is used for:
    /// - Signing documents and blocks
    /// - Authenticating with the ACP (Access Control Policy) system
    /// - Identifying this node in P2P interactions
    pub fn node_identity(&self) -> Option<Arc<RawIdentity>> {
        self.options.node_identity.clone()
    }

    /// Returns true if this database has a configured node identity.
    pub fn has_node_identity(&self) -> bool {
        self.options.node_identity.is_some()
    }

    /// Returns the node identity's DID, if configured and derivable.
    ///
    /// Used by ACP checks to apply the node-identity full-access shortcut.
    /// Returns `None` if the node identity is not configured or its public
    /// key cannot be converted into a DID.
    pub fn node_did(&self) -> Option<identity::Did> {
        self.options
            .node_identity
            .as_ref()
            .and_then(|id| id.did().ok())
    }

    /// The DID a node identity's key is registered under, when this process
    /// holds no key for it: the node whose backup trailer a remote signer
    /// seals (`defra.backup.car.seal`).
    pub fn node_identity_did(&self) -> Option<&str> {
        self.options.node_identity_did.as_deref()
    }

    /// The lens transform store this database runs its migrations on.
    /// The database's lens store: its epoch ticks run on `pool`'s deadline
    /// queue, or on a thread of their own without one.
    fn create_lens_store(
        pool: Option<&workers::Pool>,
    ) -> Result<Arc<crate::definition::migration::committed_lenses::CommittedLensStore>> {
        #[cfg(not(target_arch = "wasm32"))]
        let store = match pool {
            Some(pool) => lens::default_store_on(pool),
            None => lens::default_store(),
        };
        // A browser build compiles no lens runtime: nothing ticks.
        #[cfg(target_arch = "wasm32")]
        let store = {
            let _ = pool;
            lens::default_store()
        };
        store
            .map(crate::definition::migration::committed_lenses::CommittedLensStore::wrap)
            .map_err(|e| Error::Lens(format!("failed to create lens transform store: {}", e)))
    }

    /// Get the current transaction ID counter value.
    pub fn current_txn_id(&self) -> u64 {
        self.txn_id_counter.load(Ordering::SeqCst)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod close_tests;

/// A merge thread whose sweep was dropped still holds the store. A database
/// dropped without a close tells it to stop and waits for it, as long as a
/// close waits at most, so the store opens again once the drop returns, as it
/// does after a merge on the sweep's worker. A drop on a pool worker may not
/// wait: its store opens once the thread has stopped.
#[cfg(not(target_arch = "wasm32"))]
impl Drop for DB {
    fn drop(&mut self) {
        if !self.merge_threads.running() {
            return;
        }
        self.merge_threads.close();
        if workers::on_worker() {
            return;
        }
        let ended = workers::block_on_timeout(self.merge_threads.ended(), MERGE_THREADS_STOP);
        if ended.is_err() {
            tracing::warn!("a DiskANN merge thread did not stop before the database was dropped");
        }
    }
}

/// Releases a close's ownership when its future is dropped before finishing.
struct EndsClose<'a> {
    db: &'a DB,
    finished: bool,
}

impl Drop for EndsClose<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.db.close_state.store(0, Ordering::SeqCst);
            self.db.close_changed.notify_waiters();
        }
    }
}

/// The actor and document ACP a document projector was installed with.
pub(crate) struct ProjectionBinding {
    pub(crate) node_did: identity::Did,
    pub(crate) document_acp: Arc<dyn acp::DocumentACP>,
}

pub(crate) trait ReadLentCallback<T, Fut>: FnOnce(crate::txn::LentTxn) -> Fut
where
    Fut: Future<Output = T>,
{
}

impl<CallbackImplementation, T, Fut> ReadLentCallback<T, Fut> for CallbackImplementation
where
    Fut: Future<Output = T>,
    CallbackImplementation: FnOnce(crate::txn::LentTxn) -> Fut + ?Sized,
{
}

fn discard_txn_on_error(txn: DbTxn, error: Error, message: &'static str) -> Error {
    if let Err(discard_err) = txn.discard() {
        tracing::warn!(
            error = %discard_err,
            original_error = %error,
            "{message}"
        );
    }
    error
}

pub trait WithTxnCallback<T>: FnOnce(&DbTxn) -> Result<T> {}

impl<CallbackImplementation, T> WithTxnCallback<T> for CallbackImplementation where
    CallbackImplementation: FnOnce(&DbTxn) -> Result<T> + ?Sized
{
}

pub trait WithTxnAsyncCallback<Fut, T>: FnOnce(DbTxn) -> Fut
where
    Fut: Future<Output = (DbTxn, Result<T>)>,
{
}

impl<CallbackImplementation, Fut, T> WithTxnAsyncCallback<Fut, T> for CallbackImplementation
where
    Fut: Future<Output = (DbTxn, Result<T>)>,
    CallbackImplementation: FnOnce(DbTxn) -> Fut + ?Sized,
{
}

#[cfg(test)]
mod vector_cache_tests {
    use super::*;

    #[test]
    fn retry_transactions_share_database_vector_code_caches() {
        workers::block_on(async {
            let db = DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap();
            let ordinary = db.new_txn(true).await.unwrap();
            let basic = BasicTxn::new(&*db.store, db.next_txn_id(), true)
                .await
                .unwrap();
            let retry = db.new_db_txn(basic);

            let ordinary_cache = ordinary.vector_codes().get(17, 29);
            let retry_cache = retry.vector_codes().get(17, 29);
            assert!(Arc::ptr_eq(&ordinary_cache, &retry_cache));
        })
        .unwrap()
    }

    /// Deleting a collection drops every cache its indexes hold, and nothing
    /// else's.
    #[test]
    fn deleting_a_collection_evicts_its_vector_caches() {
        workers::block_on(async {
            let db = Arc::new(DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
            db.add_collection(
                &defra_core::RequestContext::ambient(),
                "type EvictProbe { value: String }",
            )
            .await
            .unwrap();
            let short_id = db
                .get_collection("EvictProbe")
                .unwrap()
                .unwrap()
                .schema()
                .resolved_root_id();
            db.vector_codes().get(short_id, 1);
            db.vector_codes().get(short_id, 2);
            let other = db.vector_codes().get(short_id + 1, 1);

            db.delete_collection("EvictProbe").await.unwrap();

            let left = db.vector_codes();
            assert_eq!(left.len(), 1, "only the other collection's cache stays");
            assert!(Arc::ptr_eq(&other, &left.get(short_id + 1, 1)));
        })
        .unwrap()
    }

    /// A transaction of a database is built with the database's caches, so
    /// it builds none of its own: each would allocate a lock-free map only to
    /// drop it, on every transaction.
    #[test]
    fn a_database_transaction_builds_no_code_caches() {
        workers::block_on(async {
            use crate::index::vector::engine::diskann::CODE_CACHES_BUILT;

            let db = DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap();
            let built = CODE_CACHES_BUILT.with(std::cell::Cell::get);
            for readonly in [true, false] {
                db.new_txn(readonly).await.unwrap().discard().unwrap();
            }
            assert_eq!(CODE_CACHES_BUILT.with(std::cell::Cell::get), built);
        })
        .unwrap()
    }
}
