//! [`NodeBuilder`]: opens the store, then hands the node to the one assembly.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[cfg(feature = "p2p")]
use crate::assemble::check_access_hooks;
use crate::assemble::{assemble, Extras};
use crate::config::{
    CompiledQueryGateHandle, NodeConfig, NodeSigning, Persistence, SigningKey, TransportConfig,
};
#[cfg(feature = "p2p")]
use crate::AccessHooks;
#[cfg(feature = "vera")]
use crate::DocumentAcpConfig;
#[cfg(feature = "http")]
use crate::HttpConfig;
use crate::Node;
#[cfg(feature = "otel")]
use crate::TelemetryHandle;
use crate::{Error, QueryLimits, Result};

pub use storage::StoreProfile;

/// Selects which persistent storage backend to use when `data_path` is set.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub enum StorageBackend {
    /// regolith, the one store. Kept as an enum so `with_storage_backend`
    /// stays on the builder and a later variant does not churn it.
    #[default]
    Regolith,
}

/// Builder for constructing an `Node`. Its setters fill in a
/// [`NodeConfig`], which is the one place the node's settings live.
#[derive(Default)]
pub struct NodeBuilder {
    config: NodeConfig,
    workers: Option<workers::Config>,
    data_path: Option<PathBuf>,
    storage_backend: StorageBackend,
    storage_profile: StoreProfile,
    store_tuning: storage::StoreTuning,
    storage_durability: storage::backends::DurabilityMode,
    regolith_options: Option<storage::RegolithStoreOptions>,
    embedding_url: Option<String>,
    embedding_model: Option<String>,
    embedding_api_key: Option<String>,
    at_rest_encryption_key: Option<[u8; 32]>,
    previous_at_rest_encryption_keys: Vec<[u8; 32]>,
    #[cfg(feature = "http")]
    http_config: Option<HttpConfig>,
    #[cfg(feature = "p2p")]
    access_hooks: Option<AccessHooks>,
    #[cfg(feature = "p2p")]
    stream_protocols: Vec<crate::stream_protocols::BuilderStreamProtocol>,
    #[cfg(feature = "p2p")]
    local_links: Option<defra_pinc::LinkConfig>,
    #[cfg(feature = "otel")]
    telemetry_handle: Option<TelemetryHandle>,
    crdts: Vec<crdt::Registration>,
    cutters: Vec<chunk_split::split::Registration>,
    txn_ownership: db::TxnOwnership,
    document_projector: Option<Arc<dyn db::DocumentMutationProjector>>,
    replica_registration: Option<db::merge::ReplicaRegistration>,
    #[cfg(all(test, feature = "p2p"))]
    kms_transport_wrapper: Option<crate::assemble::TestKmsTransportWrapper>,
    #[cfg(not(target_arch = "wasm32"))]
    purge_handler: Option<Arc<dyn crate::PurgeHandler>>,
    /// How long an idle explicit transaction lives, and how often the sweep
    /// looks; when set, it takes precedence over an HTTP config's setting.
    #[cfg(not(target_arch = "wasm32"))]
    transaction_idle: Option<(Duration, Duration)>,
}

/// Store tuning and a profile size the options the node builds itself, so
/// either one beside explicit regolith options is refused, for an on-disk and
/// a memory store alike, rather than one of them silently ignored.
fn refuse_tuning_over_explicit_options(
    explicit: Option<&storage::RegolithStoreOptions>,
    profile: StoreProfile,
    tuning: storage::StoreTuning,
) -> Result<()> {
    if explicit.is_some() && (!tuning.is_default() || profile != StoreProfile::Server) {
        return Err(storage::corekv::Error::InvalidStoreTuning(
            "store tuning and a store profile do not apply over explicit regolith options; \
             size the regolith options themselves"
                .into(),
        )
        .into());
    }
    Ok(())
}

/// Durability is a separate builder setting, so it is applied over the
/// caller's options rather than being one of the values they replace.
fn resolve_regolith_options(
    explicit: Option<storage::RegolithStoreOptions>,
    profile: StoreProfile,
    tuning: storage::StoreTuning,
    durability: storage::backends::DurabilityMode,
) -> Result<storage::RegolithStoreOptions> {
    refuse_tuning_over_explicit_options(explicit.as_ref(), profile, tuning)?;
    let options = match explicit {
        Some(options) => options,
        None => tuning.options_for_profile(profile)?,
    };
    Ok(options.with_durability(durability))
}

/// The memory store's options: the memory preset with `tuning` over it. A
/// profile sizes an on-disk store only, so one other than the server's is
/// refused rather than ignored.
fn memory_store_options(
    profile: StoreProfile,
    tuning: storage::StoreTuning,
) -> Result<storage::RegolithStoreOptions> {
    if profile != StoreProfile::Server {
        return Err(storage::corekv::Error::InvalidStoreTuning(format!(
            "store profile {profile} sizes an on-disk store; a memory store keeps the memory \
             preset"
        ))
        .into());
    }
    Ok(tuning.memory_options()?)
}

/// The builder's at-rest keys, current and previous, installed on `options`.
fn with_at_rest_keys(
    options: storage::RegolithStoreOptions,
    current: Option<[u8; 32]>,
    previous: &[[u8; 32]],
) -> Result<storage::RegolithStoreOptions> {
    match current {
        Some(key) => options
            .with_encryption_keys(key, previous.iter().copied())
            .map_err(Error::InvalidAtRestKeys),
        None => Ok(options),
    }
}

impl NodeBuilder {
    #[cfg(all(test, feature = "pinc-hub"))]
    pub(crate) fn with_test_kms_transport_wrapper(
        mut self,
        wrap: crate::assemble::TestKmsTransportWrapper,
    ) -> Self {
        self.kms_transport_wrapper = Some(wrap);
        self
    }

    /// Let the node accept a purge ([`Node::purge_as`](crate::Node::purge_as),
    /// `POST /purge` under collection management and dev mode). The handler
    /// is told once; the application then calls
    /// [`Node::shutdown_and_wipe`](crate::Node::shutdown_and_wipe) and builds
    /// the node again with the same settings, as Go's `PurgeAndRestart` does.
    /// Without one, a purge is refused with a 501.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_purge_handler(mut self, handler: Arc<dyn crate::PurgeHandler>) -> Self {
        self.purge_handler = Some(handler);
        self
    }

    /// Whether the node runs in development mode, which a purge needs:
    /// [`Self::with_development`] sets it, the same option the database and
    /// its node access control read.
    #[cfg(not(target_arch = "wasm32"))]
    fn development(&self) -> bool {
        self.config.development
    }

    /// What [`Node::shutdown_and_wipe`](crate::Node::shutdown_and_wipe)
    /// wipes: the store on disk, opened with its options off any pool, and
    /// the embedded Vera node's directories.
    #[cfg(not(target_arch = "wasm32"))]
    fn wipe_target(&self) -> Result<storage::WipeTarget> {
        let store = match self.data_path.as_ref() {
            Some(path) => Some((
                path.clone(),
                with_at_rest_keys(
                    resolve_regolith_options(
                        self.regolith_options.clone(),
                        self.storage_profile,
                        self.store_tuning,
                        self.storage_durability,
                    )?,
                    self.at_rest_encryption_key,
                    &self.previous_at_rest_encryption_keys,
                )?,
            )),
            None => None,
        };
        #[allow(unused_mut)]
        let mut owned_dirs = Vec::new();
        if let Some(path) = self.data_path.as_ref() {
            owned_dirs.push(db::compiled_queries::cache_dir_in(path));
        }
        #[cfg(feature = "embedded-vera")]
        if let crate::DocumentAcpConfig::EmbeddedVera(vera) = &self.config.document_acp {
            owned_dirs.extend([vera.data_dir.clone(), vera.worker_dir.clone()]);
        }
        Ok(storage::WipeTarget {
            store,
            owned_dirs,
            kept: Vec::new(),
        })
    }

    /// Install a trusted in-process document projector. It stages its changes
    /// through the mutation's transaction and cannot be selected over HTTP.
    pub fn with_document_projector(
        mut self,
        projector: Arc<dyn db::DocumentMutationProjector>,
    ) -> Self {
        self.document_projector = Some(projector);
        self
    }

    /// Register replicated documents of the listed collections with the
    /// node's remote ACP provider (Vera): a document whose creator is not one
    /// of the deployment's own actors is registered by this node as its
    /// provider's actor, with the grants `registration` asks for its creator,
    /// before its genesis merges. Off by default; a local provider and an
    /// unlisted collection are not affected.
    pub fn with_replica_registration(
        mut self,
        registration: db::merge::ReplicaRegistration,
    ) -> Self {
        self.replica_registration = Some(registration);
        self
    }

    /// The worker pool the node's data path runs on. Unset, the pool's own
    /// defaults (`workers::Config::default()`).
    pub fn with_workers(mut self, config: workers::Config) -> Self {
        self.workers = Some(config);
        self
    }

    /// Run the node's network work (signed queries, the HTTP server, P2P)
    /// on the application's network runtime. Without one, the node starts
    /// its own when it has network work to run, and stops it at shutdown.
    pub fn with_edge(mut self, edge: edge::Edge) -> Self {
        self.config.edge = Some(edge);
        self
    }

    /// Set the data directory for persistent storage.
    /// If not set, uses in-memory storage.
    pub fn data_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.data_path = Some(path.into());
        self
    }

    /// Select the persistent storage backend (default: `Regolith`, the only
    /// one).
    ///
    /// Has no effect when `data_path` is not set (in-memory mode).
    pub fn with_storage_backend(mut self, backend: StorageBackend) -> Self {
        self.storage_backend = backend;
        self
    }

    /// Set the persistent storage durability mode (default: `Immediate`).
    ///
    /// `Immediate` fsyncs acknowledged commits. `Eventual` can improve write
    /// throughput, but OS crashes may lose acknowledged writes.
    pub fn with_storage_durability(
        mut self,
        durability: storage::backends::DurabilityMode,
    ) -> Self {
        self.storage_durability = durability;
        self
    }

    /// Set the regolith store options, including its memory budget.
    ///
    /// Defaults to [`storage::RegolithStoreOptions::default`], whose sizing
    /// targets a server. An embedded host that opens the node in-process
    /// pays that budget out of its own address space, so it picks a profile
    /// here rather than inheriting one. Durability stays with
    /// [`NodeBuilder::with_storage_durability`] and is applied over whatever
    /// is set here.
    pub fn with_regolith_options(mut self, options: storage::RegolithStoreOptions) -> Self {
        self.regolith_options = Some(options);
        self
    }

    /// Set the engine-neutral store tuning applied over the selected
    /// [`StoreProfile`]. Building with non-default tuning together with
    /// [`NodeBuilder::with_regolith_options`] fails.
    pub fn with_store_tuning(mut self, tuning: storage::StoreTuning) -> Self {
        self.store_tuning = tuning;
        self
    }

    /// Bound the store's block cache and memtables by `bytes`, using the
    /// default budget division. The bound holds for entries up to an arena
    /// chunk; a larger entry or atomic batch can exceed it until its memtable
    /// flushes. This is applied over the selected profile.
    pub fn with_store_memory_budget(mut self, bytes: u64) -> Self {
        self.store_tuning.memory_budget_bytes = Some(bytes);
        self
    }

    /// Override the store's block-cache size in bytes. Zero disables it.
    pub fn with_store_block_cache_size(mut self, bytes: u64) -> Self {
        self.store_tuning.block_cache_bytes = Some(bytes);
        self
    }

    /// Override the size of one store write buffer in bytes.
    pub fn with_store_write_buffer_size(mut self, bytes: u64) -> Self {
        self.store_tuning.write_buffer_bytes = Some(bytes);
        self
    }

    /// Enable engine file encryption at rest for the persistent storage backend.
    pub fn with_at_rest_encryption_key(mut self, key: [u8; 32]) -> Self {
        self.at_rest_encryption_key = Some(key);
        self
    }

    /// Keys the store's files may still be sealed under after a rotation to
    /// the key given to [`NodeBuilder::with_at_rest_encryption_key`]. They
    /// only open what they sealed; new files use the current key.
    pub fn with_previous_at_rest_encryption_keys<I>(mut self, keys: I) -> Self
    where
        I: IntoIterator<Item = [u8; 32]>,
    {
        self.previous_at_rest_encryption_keys = keys.into_iter().collect();
        self
    }

    /// Set the maximum number of auto-commit transaction conflict retries.
    pub fn with_max_txn_retries(mut self, retries: u32) -> Self {
        self.config.max_txn_retries = Some(retries);
        self
    }

    /// Set the maintenance sweep interval independently of commit-triggered work.
    pub fn with_deferred_index_sweep(mut self, every: Duration) -> Self {
        self.config.deferred_index_sweep = Some(every);
        self
    }

    /// Set how long the node commits no write before it compacts its store;
    /// zero turns idle compaction off.
    pub fn with_compact_idle_after(mut self, idle: Duration) -> Self {
        self.config.compact_idle_after = Some(idle);
        self
    }

    /// Set the soft deadline a clean close checks before each compaction slice; zero turns
    /// it off.
    pub fn with_compact_on_close_budget(mut self, budget: Duration) -> Self {
        self.config.compact_on_close_budget = Some(budget);
        self
    }

    /// Set the interval at which the vector index sweep looks for HNSW
    /// rebuilds and DiskANN merges; zero disables the sweep.
    pub fn with_vector_index_sweep(mut self, every: Duration) -> Self {
        self.config.vector_index_sweep = Some(every);
        self
    }

    /// Set the bytes vector indexes may keep in memory between searches,
    /// across every index on the node.
    pub fn with_vector_memory_budget(mut self, bytes: u64) -> Self {
        self.config.vector_memory_budget = Some(bytes);
        self
    }

    /// Set the fallback OpenAI-compatible embedding base URL.
    pub fn with_embedding_url(mut self, url: impl Into<String>) -> Self {
        self.embedding_url = Some(url.into());
        self
    }

    /// Set the fallback embedding model name used when the schema leaves it empty.
    pub fn with_embedding_model(mut self, model: impl Into<String>) -> Self {
        self.embedding_model = Some(model.into());
        self
    }

    /// Set the resolved embedding API key value used for Authorization headers.
    pub fn with_embedding_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.embedding_api_key = Some(api_key.into());
        self
    }

    /// Configure the node to use document ACP backed by a vera.rs node.
    ///
    /// A node in Vera mode signs every block it writes: with no signing
    /// configured it generates its identity, and
    /// [`with_identity_only`](Self::with_identity_only) is refused at
    /// [`NodeBuilder::build`] with [`Error::SigningOffInVeraMode`].
    ///
    /// Requires the `vera` feature (on by default).
    #[cfg(feature = "vera")]
    pub fn with_vera(mut self, config: crate::VeraConfig) -> Self {
        self.config.document_acp = DocumentAcpConfig::Vera(config);
        self
    }

    /// Configure remote Vera ACP with an operator-pinned ML-DSA transition.
    #[cfg(feature = "vera")]
    pub fn with_vera_transition(
        mut self,
        config: crate::VeraConfig,
        finality: crate::Mldsa65FinalityConfig,
    ) -> Self {
        self.config.document_acp = DocumentAcpConfig::VeraTransition(config, finality);
        self
    }

    /// Use a document ACP provider the host built, for example one over a
    /// Vera node it runs itself. The node wires it as it wires
    /// [`with_vera`](Self::with_vera): verified access decisions without
    /// a cache, remote policies mirrored locally, owed registrations gated.
    ///
    /// A node in Vera mode signs every block it writes: with no signing
    /// configured it generates its identity, and
    /// [`with_identity_only`](Self::with_identity_only) is refused at
    /// [`NodeBuilder::build`] with [`Error::SigningOffInVeraMode`].
    ///
    /// Requires the `vera` feature (on by default).
    #[cfg(feature = "vera")]
    pub fn with_document_acp_provider(mut self, provider: crate::DocumentAcpProvider) -> Self {
        self.config.document_acp = DocumentAcpConfig::Provider(provider);
        self
    }

    /// Run a single-validator Vera node in this process and use it for
    /// document ACP. The node starts before document ACP is set up and stops
    /// in [`Node::shutdown`](crate::Node::shutdown).
    ///
    /// A node in Vera mode signs every block it writes: with no signing
    /// configured it generates its identity, and
    /// [`with_identity_only`](Self::with_identity_only) is refused at
    /// [`NodeBuilder::build`] with [`Error::SigningOffInVeraMode`].
    ///
    /// Requires the `embedded-vera` feature.
    #[cfg(feature = "embedded-vera")]
    pub fn with_embedded_vera(mut self, config: crate::EmbeddedVeraConfig) -> Self {
        self.config.document_acp = DocumentAcpConfig::EmbeddedVera(Box::new(config));
        self
    }

    /// Use an identity already registered in DefraDB's process-local signing registry.
    ///
    /// The caller must register the signer before calling [`NodeBuilder::build`].
    /// Registered identities may be backed by exportable private key bytes or by a
    /// remote signer such as a host Secure Enclave adapter.
    pub fn with_node_identity_did(mut self, did: impl Into<String>) -> Self {
        self.config.signing = NodeSigning::RegisteredIdentity { did: did.into() };
        self
    }

    /// Enable Node Access Control (NAC) with the configured node identity as owner.
    ///
    /// NAC is disabled by default. When enabled, DB-layer node operations are
    /// gated by the NAC policy; the node's own identity always retains full
    /// access (it is the owner). Requires [`NodeBuilder::with_node_identity_did`]
    /// to be set with an identity backed by local key bytes, so the node DID can
    /// own the policy — [`NodeBuilder::build`] fails otherwise.
    pub fn with_node_acp_enabled(mut self) -> Self {
        self.config.node_acp_enabled = true;
        self
    }

    /// Enable Node Access Control (NAC) owned by `owner`, the identity
    /// starting the node, as Go's `start` with NAC enabled does. The owner
    /// needs no key on the node: only its DID is stored. The owner is set
    /// only the first time NAC is set up on the store; a later start that
    /// names another owner keeps the first one and logs a warning.
    pub fn with_node_acp_owner(mut self, owner: impl Into<String>) -> Self {
        self.config.node_acp_enabled = true;
        self.config.node_acp_owner = Some(owner.into());
        self
    }

    /// Run the node in development mode, as `defradb start --development`
    /// does: it serves what only a development node may (purge, dump, backup
    /// import and export, lens modules named by a path on the node's disk,
    /// node access control purge), to every caller alike. Off by default.
    pub fn with_development(mut self, development: bool) -> Self {
        self.config.development = development;
        self
    }

    /// Set the deadline for looking up remote relationship authority.
    pub fn with_relationship_lookup_timeout(mut self, timeout: Duration) -> Self {
        self.config.relationship_lookup_timeout = Some(timeout);
        self
    }

    /// Set the bound on each step of a GraphQL request, mutations included:
    /// preparing it, and each attempt at running it. A commit already handed
    /// over when an attempt is stopped still lands.
    ///
    /// `Duration::ZERO` disables it. The default is 30 seconds.
    pub fn with_query_timeout(mut self, timeout: Duration) -> Self {
        self.config.query_timeout = Some(timeout);
        self
    }

    /// Set GraphQL parsing and filter evaluation limits.
    pub fn with_query_limits(mut self, limits: QueryLimits) -> Self {
        self.config.query_limits = limits;
        self
    }

    /// Enable or disable the introspection schema cache. Enabled by default.
    pub fn with_introspection_cache(mut self, enabled: bool) -> Self {
        self.config.introspection_cache = Some(enabled);
        self
    }

    /// Turn compiled queries on or off. They are on by default; a node that
    /// has them off answers every query the same way, without compiling it.
    pub fn with_compiled_queries(mut self, enabled: bool) -> Self {
        self.config.compiled_queries = Some(enabled);
        self
    }

    /// Limit the compiled queries kept on disk to `bytes`. The default is
    /// 512 MiB; a limit under 16 MiB fails the build of a node whose store is
    /// on disk.
    pub fn with_compiled_query_cache_bytes(mut self, bytes: u64) -> Self {
        self.config.compiled_query_cache_bytes = Some(bytes);
        self
    }

    /// Turn the sharing of compiled queries with peers on or off. It is on by default and takes
    /// effect only on a node with P2P and compiled queries on: the node tells its peers each query
    /// shape it compiled after running it, and prepares the shapes they tell it.
    pub fn with_compiled_query_sharing(mut self, enabled: bool) -> Self {
        self.config.compiled_query_sharing = Some(enabled);
        self
    }

    /// Hold every compiled-query round at `gate` before it runs, so a test can watch a round in
    /// flight while the node stops.
    pub fn with_compiled_query_gate(
        mut self,
        gate: Arc<dyn db::compiled_queries::CompiledQueryGate>,
    ) -> Self {
        self.config.compiled_query_gate = Some(CompiledQueryGateHandle(gate));
        self
    }

    /// Ask `filter` whether to keep each replicated document before its
    /// commit stores anything.
    pub fn with_replication_filter(
        mut self,
        filter: Arc<dyn db::replication_filter::ReplicationFilter>,
    ) -> Self {
        self.config.replication_filter = Some(crate::ReplicationFilterHandle(filter));
        self
    }

    /// Pause a collection action once its in-progress record is visible.
    pub fn with_action_start_gate(mut self, gate: Arc<dyn crate::ActionStartGate>) -> Self {
        self.config.action_start_gate = Some(crate::ActionStartGateHandle(gate));
        self
    }

    /// Hold every index backfill at `gate` before each of its batches, so a
    /// test can watch a build half done. Go's `db.IndexBuildGate`.
    pub fn with_index_build_gate(
        mut self,
        gate: Arc<dyn db::index::build_gate::IndexBuildGate>,
    ) -> Self {
        self.config.index_build_gate = Some(crate::IndexBuildGateHandle(gate));
        self
    }

    /// Hold every backup export's check at `gate` before each document, and
    /// tell it when each export's task ends, so a test can watch an export
    /// whose caller went away stop.
    pub fn with_backup_export_gate(mut self, gate: Arc<dyn db::backup::ExportGate>) -> Self {
        self.config.backup_export_gate = Some(crate::BackupExportGateHandle(gate));
        self
    }

    /// Back the store up into `dir` when asked (`defra.backup.store`). A
    /// node with a store on disk built without one refuses store backups.
    pub fn with_backup_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.config.backup_dir = Some(dir.into());
        self
    }

    /// Indexes at most `docs` documents per backfill transaction.
    pub fn with_backfill_batch_docs(mut self, docs: usize) -> Self {
        self.config.backfill_batch_docs = Some(docs.max(1));
        self
    }

    /// Hold every explicit transaction commit at `gate` before it is handed
    /// to its owner, so a test can prove a commit whose HTTP answer passed its
    /// bound still lands.
    pub fn with_commit_gate(mut self, gate: Arc<dyn db::CommitGate>) -> Self {
        self.config.commit_gate = Some(crate::CommitGateHandle(gate));
        self
    }

    /// Enable the HTTP GraphQL server.
    #[cfg(feature = "http")]
    pub fn with_http(mut self, config: HttpConfig) -> Self {
        self.http_config = Some(config);
        self
    }

    /// Set the server-side bound on waiting for a transaction commit.
    ///
    /// `Duration::ZERO` disables the bound. A commit still running when the
    /// bound passes keeps running.
    #[cfg(feature = "http")]
    pub fn with_commit_timeout(mut self, timeout: Duration) -> Self {
        self.http_config
            .as_mut()
            .expect("an HTTP config")
            .commit_timeout = timeout;
        self
    }

    /// Enable P2P replication over pinc: direct connections, and topics
    /// through the hubs the config names.
    ///
    /// Requires the `p2p` feature, which implies `native`.
    #[cfg(feature = "p2p")]
    pub fn with_pinc(mut self, config: crate::PincConfig) -> Self {
        self.config.transport = TransportConfig::Pinc(config);
        self
    }

    /// Hand a pre-built telemetry handle to the node so it owns shutdown.
    ///
    /// The caller is responsible for calling [`telemetry::init`] and
    /// composing the bridge layer onto their `tracing` subscriber — this
    /// method just transfers ownership of the lifecycle handle so the node
    /// flushes providers when it shuts down. Because the handle is moved,
    /// calling this twice is a compile error rather than a silent overwrite.
    ///
    /// For a one-call ergonomic version, callers can write
    /// `.with_telemetry(telemetry::init(cfg, edge)?.0)` — `init` exports on
    /// the given network `edge` and returns `(TelemetryHandle, SdkTracer)`.
    #[cfg(feature = "otel")]
    pub fn with_telemetry(mut self, handle: TelemetryHandle) -> Self {
        self.telemetry_handle = Some(handle);
        self
    }

    /// A custom CRDT type, which a field takes with `@crdt(custom: "<name>")`;
    /// `crdt.ctype()` is `CType::Custom` of that name. The type implements
    /// [`crdt::FieldCrdt`] and passes `crdt::field::testing::check_field_crdt`.
    ///
    /// The type belongs to this node alone: another node in the process has
    /// only the types its own builder registers. A node without the type
    /// keeps and replicates definitions naming it, leaves the field out of
    /// its queries, and parks the field's blocks it receives; a later build
    /// with the type merges them. Parking covers received blocks only: once
    /// a write on this store has stored a value of the type, the store
    /// records it, and [`build`](Self::build) without the type fails with
    /// [`Error::DatabaseOpen`](crate::Error::DatabaseOpen) holding
    /// [`db::Error::UnregisteredStoredCrdt`] (checked by
    /// `DB::check_stored_crdts`), because the node could neither merge two
    /// such values nor rewrite the document without dropping the field's
    /// part. Building again with the type opens the store unchanged.
    /// Registering two types under one name fails [`build`](Self::build).
    pub fn with_crdt<T>(mut self, crdt: T) -> Self
    where
        T: crdt::FieldCrdt + 'static,
    {
        self.crdts.push(crdt::Registration::new(crdt));
        self
    }

    /// A `@chunk` cutter, which a field takes with `@chunk(cutter: "<name>")`,
    /// in the crate the cutter is defined in. It implements
    /// [`chunk_split::split::Cutter`] and reports the name it is registered
    /// under.
    ///
    /// The cutter belongs to this node alone: another node in the process has
    /// only the cutters its own builder registers, and the built-in `text` one
    /// every node has. A node without a cutter keeps and replicates definitions
    /// naming it, and refuses to write or check the chunks of the fields that
    /// name it, naming the cutters it does provide; a later build with the
    /// cutter writes and merges them. Registering two cutters under one name,
    /// or one that reports another name, fails [`build`](Self::build).
    pub fn with_cutter<B, C>(mut self, name: &'static str, build: B) -> Self
    where
        B: chunk_split::split::BuildCutter<C>,
        C: chunk_split::split::Cutter + 'static,
    {
        self.cutters
            .push(chunk_split::split::Registration::new(name, build));
        self
    }

    /// Start from `config`, replacing every setting a setter filled in before.
    pub fn with_config(mut self, config: NodeConfig) -> Self {
        self.config = config;
        self
    }

    /// The settings the setters have filled in so far.
    pub fn config(&self) -> &NodeConfig {
        &self.config
    }

    /// Size the store for an embedded host ([`StoreProfile::Embedded`]) rather
    /// than a server. Building with a profile other than the server's
    /// together with [`NodeBuilder::with_regolith_options`] fails, as does a
    /// non-server profile without a data path.
    pub fn with_store_profile(mut self, profile: StoreProfile) -> Self {
        self.storage_profile = profile;
        self
    }

    /// Run the transport `transport` names.
    pub fn with_transport(mut self, transport: TransportConfig) -> Self {
        self.config.transport = transport;
        self
    }

    /// Keep the transport identity in an application-owned keyring.
    ///
    /// The backend must provide durable storage and its own namespace per node.
    /// Startup rejects existing plaintext peer keys; this does not erase or
    /// migrate historical key material from a database or its backups.
    pub fn with_peer_keyring(mut self, keyring: Arc<dyn keyring::Keyring>) -> Self {
        self.config.peer_keyring = Some(crate::PeerKeyring::new(keyring));
        self
    }

    /// Use `key` as the transport identity for this start only, as Go's
    /// `P2PPrivateKey`: it wins over the keyring and the store's key, and is
    /// recorded in neither, so a later start without it uses the store's key.
    pub fn with_start_peer_key(mut self, key: crate::StartPeerKey) -> Self {
        self.config.start_peer_key = Some(key);
        self
    }

    /// Sign as a node identity the node creates from `key`.
    pub fn with_signing_key(mut self, key: SigningKey) -> Self {
        self.config.signing = NodeSigning::Enabled { key: Some(key) };
        self
    }

    /// Sign as a node identity the node generates.
    pub fn enable_signing(mut self) -> Self {
        self.config.signing = NodeSigning::Enabled { key: None };
        self
    }

    /// Keep the node identity [`NodeBuilder::with_signing_key`],
    /// [`NodeBuilder::enable_signing`] or [`NodeBuilder::with_node_identity_did`]
    /// gives the node, for P2P, the KMS and NAC, but write unsigned blocks and
    /// run each request as its caller, never as the node: Go's `NodeIdentity`
    /// with `EnableSigning` off.
    ///
    /// The node's own calls ([`Node::execute`], [`Node::add_collection`],
    /// [`Node::new_txn`] and the rest of the unscoped node) then act
    /// as no one. With node access control enabled they are checked as
    /// anonymous, as Go checks a call that names no identity; a request that
    /// names the node's DID keeps the node's full access. The transactions the
    /// node begins are owned by no one, so requests that name no identity run
    /// in them. A trusted document projector still acts as the node's DID.
    ///
    /// [`NodeBuilder::build`] fails with [`Error::IdentityOnlyNeedsIdentity`]
    /// when nothing gives the node an identity, and with
    /// [`Error::SigningOffInVeraMode`] when its document access control is
    /// Vera: a node in Vera mode signs every block it writes.
    pub fn with_identity_only(mut self) -> Self {
        self.config.identity_only = true;
        self
    }

    /// Sign with the node identity but run each request as its caller, never
    /// as the node: a request that names nobody acts as no one, and a
    /// document it adds has no owner. This is
    /// [`with_identity_only`](Self::with_identity_only) without turning
    /// signing off, for a node that must sign, as one in Vera mode does.
    pub fn with_requests_as_callers(mut self) -> Self {
        self.config.requests_as_callers = true;
        self
    }

    /// Replicas' bytes per block chunk; the database default when unset.
    pub fn with_chunk_size(mut self, bytes: usize) -> Self {
        self.config.chunk_size = Some(bytes);
        self
    }

    /// How long an upload of a Blob value lives unused; the database default
    /// when unset. Zero keeps it until it is aborted (`defra.blob.upload.abort`).
    pub fn with_blob_upload_idle_age(mut self, age: std::time::Duration) -> Self {
        self.config.blob_upload_idle_age = Some(age);
        self
    }

    /// Pieces an open reader of a Blob value fetches ahead; the database default
    /// when unset. Zero fetches none (`defra.blob.partial.read_ahead`).
    pub fn with_blob_read_ahead(mut self, pieces: usize) -> Self {
        self.config.blob_read_ahead = Some(pieces);
        self
    }

    /// How often the node removes the Blob pieces nobody uses; never when unset
    /// or zero, or in a browser (`defra.piece.gc.when`).
    pub fn with_blob_sweep_interval(mut self, every: std::time::Duration) -> Self {
        self.config.blob_sweep_interval = Some(every);
        self
    }

    /// Install the app's own access control. Only a node with a P2P
    /// transport accepts it: `build` fails without one.
    #[cfg(feature = "p2p")]
    pub fn with_access_hooks(mut self, hooks: AccessHooks) -> Self {
        self.access_hooks = Some(hooks);
        self
    }

    /// Serve `protocol` on the node's pinc connections: a stream a peer opens
    /// with its tag is admitted as Defra's own are, then handed to `handler`,
    /// which runs on the edge runtime's pool, off the endpoint's thread. The
    /// handler reaches the database through the node's request path
    /// ([`Node::execute_request`]); see [`defra_pinc::StreamHandler`]. The
    /// endpoint owns the handler. A handler must not hold an `Arc<Node>`: the
    /// node owns the endpoint, so a strong handle makes a cycle. Use
    /// [`with_stream_protocol_with`](Self::with_stream_protocol_with) when the
    /// handler needs the node and take its weakly held context from there.
    /// `build` fails without a P2P transport, for a protocol
    /// [`defra_pinc::StreamProtocol::validate`] refuses, and for a tag given
    /// twice.
    #[cfg(feature = "p2p")]
    pub fn with_stream_protocol(
        mut self,
        protocol: defra_pinc::StreamProtocol,
        handler: Arc<dyn defra_pinc::StreamHandler>,
    ) -> Self {
        self.stream_protocols
            .push(crate::stream_protocols::BuilderStreamProtocol::ready(
                protocol, handler,
            ));
        self
    }

    /// Serve `protocol` with a handler built from [`StreamContext`], once the
    /// node is assembled. The context holds the node weakly and names the
    /// serving node's peer ID; [`crate::StreamContext::node`] returns a handle to the
    /// node's request path while it is live, and `None` after shutdown or
    /// drop. The handler is freed when the node is shut down or dropped, on
    /// a runtime the node owns and on one given with
    /// [`with_edge`](Self::with_edge). The handler must not retain an
    /// `Arc<Node>`: the node owns the endpoint that owns the handler, so a
    /// strong handle leaks both. A stream is reset if its handler task runs
    /// before installation, and served if it runs afterwards, even if the
    /// stream arrived earlier.
    ///
    /// `make` runs once, synchronously inside `build` on the caller's thread,
    /// after the P2P endpoint has started and before `build` returns; it may
    /// call [`crate::StreamContext::node`]. Keep it quick, and do not panic in it: a
    /// panic unwinds out of `build` and drops the assembled node without
    /// [`Node::shutdown`].
    ///
    /// [`StreamContext`]: crate::StreamContext
    #[cfg(feature = "p2p")]
    pub fn with_stream_protocol_with<F>(
        mut self,
        protocol: defra_pinc::StreamProtocol,
        make: F,
    ) -> Self
    where
        F: crate::MakeHandler,
    {
        self.stream_protocols
            .push(crate::stream_protocols::BuilderStreamProtocol::with(
                protocol, make,
            ));
        self
    }

    /// Carry the node's P2P connections over the embedder's local links too,
    /// such as a phone's Bluetooth LE channels: a nearby peer is reached with
    /// no network between the two. The embedder drives its radio through the
    /// [`defra_pinc::LocalLinks`] handle that came with `links`' port. `build`
    /// fails without a P2P transport, and for a `max_links` outside 1 to
    /// [`defra_pinc::LinkConfig::MAX_LINKS`].
    #[cfg(feature = "p2p")]
    pub fn with_local_links(mut self, links: defra_pinc::LinkConfig) -> Self {
        self.local_links = Some(links);
        self
    }

    /// Which requests may reach a transaction this node began. Unset, only
    /// requests acting as the identity that began it;
    /// [`db::TxnOwnership::Embedder`] suits a node whose embedding process is
    /// its only caller, such as the one behind the C API.
    pub fn with_txn_ownership(mut self, ownership: db::TxnOwnership) -> Self {
        self.txn_ownership = ownership;
        self
    }

    /// End explicit transactions no request has used for `idle`, checking
    /// every `sweep`, on a node with or without an HTTP server: the sweep is
    /// a job on a worker's deadline queue, read through the Env clock. A zero
    /// `idle` keeps transactions until they are committed or discarded. This
    /// setting takes precedence over an HTTP config's idle timeout, which
    /// applies only when this is not called.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_transaction_idle_timeout(mut self, idle: Duration, sweep: Duration) -> Self {
        self.transaction_idle = Some((idle, sweep));
        self
    }

    /// Build and start the embedded DefraDB node.
    pub async fn build(mut self) -> Result<Node> {
        let crdts = crdt::Crdts::new(std::mem::take(&mut self.crdts))?;
        let cutters = chunk_split::split::Cutters::new(std::mem::take(&mut self.cutters))?;
        #[cfg(feature = "p2p")]
        check_access_hooks(&self.config, self.access_hooks.as_ref())?;
        #[cfg(feature = "p2p")]
        if !self.stream_protocols.is_empty()
            && matches!(self.config.transport, TransportConfig::None)
        {
            return Err(Error::StreamProtocolsNeedP2P);
        }
        #[cfg(feature = "p2p")]
        let (stream_protocols, deferred_stream_protocols) =
            crate::stream_protocols::split(std::mem::take(&mut self.stream_protocols));
        #[cfg(feature = "p2p")]
        if let Some(links) = &self.local_links {
            if matches!(self.config.transport, TransportConfig::None) {
                return Err(Error::LocalLinksNeedP2P);
            }
            links.validate()?;
        }

        #[cfg(feature = "http")]
        let (serves_http, http_idle) = match self.http_config.as_ref() {
            Some(config) => (
                true,
                Some((
                    config.transaction_idle_timeout,
                    config.transaction_cleanup_interval,
                )),
            ),
            None => (false, None),
        };
        #[cfg(all(not(feature = "http"), not(target_arch = "wasm32")))]
        let http_idle: Option<(Duration, Duration)> = None;
        #[cfg(not(target_arch = "wasm32"))]
        let transaction_cleanup = match self.transaction_idle.or(http_idle) {
            Some((idle, _)) if idle.is_zero() => None,
            Some((_, sweep)) if sweep.is_zero() => return Err(Error::ZeroCleanupInterval),
            Some((idle, sweep)) => Some(crate::TransactionCleanupConfig {
                max_idle_age: idle,
                sweep_interval: sweep,
            }),
            None => None,
        };

        #[cfg(feature = "http")]
        if serves_http && self.txn_ownership == db::TxnOwnership::Embedder {
            return Err(crate::Error::HttpEmbedderTransactionOwnership);
        }

        #[cfg(not(target_arch = "wasm32"))]
        let wipe_target = self.wipe_target()?;
        #[cfg(not(target_arch = "wasm32"))]
        let compiled_queries = self
            .config
            .compiled_queries
            .unwrap_or(true)
            .then(|| {
                let options = db::compiled_queries::CompiledQueryOptions::for_store(
                    self.data_path.as_deref(),
                    self.config.compiled_query_cache_bytes,
                    self.at_rest_encryption_key,
                    self.storage_profile == StoreProfile::Embedded,
                )
                .with_sharing(self.config.compiled_query_sharing.unwrap_or(true));
                let options = match self.config.compiled_query_gate.take() {
                    Some(gate) => options.with_query_gate(gate.0),
                    None => options,
                };
                options.validate().map(|()| options)
            })
            .transpose()?;
        let extras = Extras {
            #[cfg(not(target_arch = "wasm32"))]
            compiled_queries,
            embedding_url: self.embedding_url.take(),
            embedding_model: self.embedding_model.take(),
            embedding_api_key: self.embedding_api_key.take(),
            txn_ownership: self.txn_ownership,
            document_projector: self.document_projector.take(),
            #[cfg(not(target_arch = "wasm32"))]
            purge_handler: self.purge_handler.take(),
            #[cfg(not(target_arch = "wasm32"))]
            development: self.development(),
            #[cfg(not(target_arch = "wasm32"))]
            wipe_target,
            replica_registration: self.replica_registration.take(),
            cutters,
            #[cfg(all(test, feature = "p2p"))]
            kms_transport_wrapper: self.kms_transport_wrapper.take(),
            #[cfg(not(target_arch = "wasm32"))]
            transaction_cleanup,
            #[cfg(feature = "http")]
            serves_http,
            #[cfg(feature = "p2p")]
            access_hooks: self.access_hooks.take(),
            #[cfg(feature = "p2p")]
            stream_protocols,
            #[cfg(feature = "p2p")]
            local_links: self.local_links.take(),
            #[cfg(feature = "otel")]
            telemetry: self.telemetry_handle.take(),
        };

        self.config.persistence = if self.data_path.is_some() {
            Persistence::Persistent
        } else {
            Persistence::Memory
        };
        let config = self.config.clone();
        let query_limits = config.query_limits;
        #[cfg(feature = "http")]
        let identity_only = config.identity_only;
        #[cfg(all(feature = "http", not(target_arch = "wasm32")))]
        let node_acp_enabled = config.node_acp_enabled;
        query_limits.check_fragment_nesting()?;
        let workers = self.workers.take();
        #[cfg(feature = "http")]
        let http_config = self.http_config.take();
        // Borrowing the builder across assembly would require the one-shot
        // stream factories to be Sync for the build future to be Send.
        let node = Box::pin(assemble(
            move |pool| self.open_store(pool, crdts),
            config,
            workers,
            extras,
        ))
        .await?;
        #[cfg(feature = "p2p")]
        let node = if deferred_stream_protocols.is_empty() {
            node
        } else {
            let context = crate::StreamContext::new(
                Arc::downgrade(&node.state().stream_node),
                node.state().stream_node.local_peer_id().clone(),
            );
            for deferred in deferred_stream_protocols {
                deferred.build(context.clone()).install();
            }
            node
        };

        // Spawn the HTTP server if configured.
        #[cfg(feature = "http")]
        if let Some(http_cfg) = http_config {
            let network = node
                .state()
                .network
                .as_ref()
                .ok_or(Error::HttpNeedsNetwork)?;
            let server_config = defra_http::ServerConfig {
                address: http_cfg.address,
                request_timeout: crate::timeout_secs(http_cfg.request_timeout),
                commit_timeout_ms: crate::timeout_millis(http_cfg.commit_timeout),
                max_backup_size: http_cfg.max_backup_size,
                query_limits,
                no_signing: identity_only,
                ..Default::default()
            };
            let server = defra_http::Server::from_arc_with_config(
                node.state().runner.clone(),
                server_config,
                network.requests().clone(),
            )
            .with_event_bus_arc(node.state().event_bus.clone())
            .with_rest_arc(node.state().rest.clone())
            .with_storage_stats(Arc::clone(node.database()))
            .with_pool(node.state().pool.clone())
            .with_client_arc(Arc::new(db::DbClient::new(
                Arc::clone(&node.state().txn_registry),
                Arc::clone(&node.state().document_acp),
                query_limits,
            )));

            #[cfg(not(target_arch = "wasm32"))]
            let server = server.with_index_arc(defra_http::index_adapter::IndexAdapter::new_arc(
                Arc::clone(node.database()),
            ));
            #[cfg(not(target_arch = "wasm32"))]
            let server = {
                let collections =
                    defra_http::collection_mgmt_adapter::CollectionManagementAdapter::new_arc(
                        Arc::clone(node.database()),
                    );
                // The event stream gates chunk events by collection even without the management routes.
                let server = server.with_collection_lookup_arc(collections.clone());
                // The gate is always wired: the route asks the node's own
                // development option before collection management, which
                // without the management routes answers 503.
                let server = server.with_purge_arc(node.state().purge.clone());
                match http_cfg.collection_management {
                    true => server
                        .with_collection_mgmt_arc(collections)
                        .with_purge_arc(node.state().purge.clone()),
                    false => server,
                }
            };
            // With node ACP configured, the routes that check permissions at
            // the edge (events, P2P, `/node/*`) check them, as `defradb
            // start` does. Configured covers a store a previous run enabled
            // node ACP in: the adapter then follows its status, disabled and
            // re-enabled included. A node never configured gets no adapter,
            // so `/acp/node/enable` cannot hand an open node to its first
            // caller.
            #[cfg(not(target_arch = "wasm32"))]
            let nac_configured = node_acp_enabled
                || db::NacManagerApi::status(&**node.nac_manager()).await
                    != acp::nac::NacStatus::NotConfigured;
            #[cfg(not(target_arch = "wasm32"))]
            let server = match nac_configured {
                true => server.with_nac_arc(Arc::new(
                    defra_http::nac_adapter::NacAdapter::new(Arc::clone(node.nac_manager()))
                        .placed_on(node.state().pool.as_ref()),
                )),
                false => server,
            };

            // A local document ACP is the node's own store: its routes run on
            // the pool, as the node's own calls do.
            let server = match node.state().remote_acp {
                true => server,
                false => server.with_local_acp(),
            };

            // The node's own DID, however it was configured: a registered
            // identity, or one signing generated or was given a key for.
            let server = if let Some(did) = node.node_identity_did() {
                server.with_node_identity_did(did.to_owned())
            } else {
                server
            };

            #[cfg(feature = "p2p")]
            let server = if let Some(p2p) = node.p2p_arc() {
                server.with_p2p_arc(p2p)
            } else {
                server
            };

            #[cfg(feature = "p2p")]
            let server = match node
                .p2p_system()
                .and_then(|system| system.manage_requester())
            {
                Some(requester) => server.with_manage_arc(Arc::clone(requester)),
                None => server,
            };

            let server = match http_cfg.authenticated_routes {
                Some(routes) => server.with_authenticated_routes(routes),
                None => server,
            };
            let server = match http_cfg.extra_routes {
                Some(extra) => server.with_extra_routes(extra),
                None => server,
            };
            let server = match http_cfg.router_transform {
                Some(transform) => server.with_router_transform(transform),
                None => server,
            };
            let addr = http_cfg.address;
            let bound = http_cfg.listener;
            // The server runs in the node's request scope: draining it
            // stops the server accepting first and waits for its requests.
            drop(network.requests().spawn(async move {
                let served = match bound {
                    Some(listener) => server.serve_on(listener).await,
                    None => server.run().await,
                };
                if let Err(e) = served {
                    tracing::error!(error = %e, address = %addr, "HTTP server exited with error");
                }
            }));
            tracing::info!(address = %addr, "HTTP server started");
        }
        #[cfg(not(feature = "http"))]
        let _ = query_limits;

        Ok(node)
    }

    /// Opens the node's regolith store on `pool`, in memory or at `data_path`.
    fn open_store(
        &self,
        pool: &workers::Pool,
        crdts: crdt::Crdts,
    ) -> Result<Arc<storage::RegolithStore>> {
        refuse_tuning_over_explicit_options(
            self.regolith_options.as_ref(),
            self.storage_profile,
            self.store_tuning,
        )?;
        let store = if let Some(path) = self.data_path.as_ref() {
            // A missing store is meaningful to rewrite recovery. Regolith creates
            // the parent directories and decides when to create the store itself.
            tracing::info!(
                storage_backend = "regolith",
                data_path = %path.display(),
                "node starting"
            );
            let opts = with_at_rest_keys(
                resolve_regolith_options(
                    self.regolith_options.clone(),
                    self.storage_profile,
                    self.store_tuning,
                    self.storage_durability,
                )?
                .placed_on(pool)
                .with_crdts(crdts),
                self.at_rest_encryption_key,
                &self.previous_at_rest_encryption_keys,
            )?;
            storage::RegolithStore::open_with_options(path, opts).map_err(Error::StoreOpen)?
        } else {
            tracing::info!(
                storage_backend = "memory",
                "node starting (ephemeral, no data_path)"
            );
            storage::RegolithStore::open_with_options(
                "memory",
                with_at_rest_keys(
                    memory_store_options(self.storage_profile, self.store_tuning)?
                        .placed_on(pool)
                        .with_crdts(crdts),
                    self.at_rest_encryption_key,
                    &self.previous_at_rest_encryption_keys,
                )?,
            )
            .map_err(Error::MemoryStoreOpen)?
        };
        Ok(Arc::new(store))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn node_builder_accepts_regolith_options() {
        let builder =
            crate::Node::builder().with_regolith_options(storage::RegolithStoreOptions::embedded());

        assert_eq!(
            builder
                .regolith_options
                .as_ref()
                .map(|options| options.engine.get_write_buffer_size()),
            Some(256 * 1024)
        );
    }

    #[test]
    fn the_embedded_profile_sizes_the_store_for_an_embedded_host() {
        let resolved = super::resolve_regolith_options(
            None,
            super::StoreProfile::Embedded,
            storage::StoreTuning::default(),
            storage::backends::DurabilityMode::Immediate,
        )
        .unwrap();

        assert_eq!(resolved.engine.get_write_buffer_size(), 256 * 1024);
        assert_eq!(resolved.engine.get_block_cache_size(), 0);
    }

    #[test]
    fn regolith_options_default_to_server_sizing() {
        let resolved = super::resolve_regolith_options(
            None,
            super::StoreProfile::Server,
            storage::StoreTuning::default(),
            storage::backends::DurabilityMode::Immediate,
        )
        .unwrap();
        let server = storage::RegolithStoreOptions::default();

        assert_eq!(
            resolved.engine.get_write_buffer_size(),
            server.engine.get_write_buffer_size()
        );
        assert_eq!(
            resolved.engine.get_block_cache_size(),
            server.engine.get_block_cache_size()
        );
    }

    #[test]
    fn explicit_regolith_options_survive_and_durability_stays_with_the_builder() {
        let resolved = super::resolve_regolith_options(
            Some(storage::RegolithStoreOptions::embedded()),
            super::StoreProfile::Server,
            storage::StoreTuning::default(),
            storage::backends::DurabilityMode::Eventual,
        )
        .unwrap();
        let expected = storage::RegolithStoreOptions::embedded()
            .with_durability(storage::backends::DurabilityMode::Eventual);

        assert_eq!(resolved.engine.get_write_buffer_size(), 256 * 1024);
        assert_eq!(resolved.engine.get_block_cache_size(), 0);
        assert_eq!(format!("{resolved:?}"), format!("{expected:?}"));
    }

    #[test]
    fn store_tuning_is_applied_over_the_profile() {
        let resolved = super::resolve_regolith_options(
            None,
            super::StoreProfile::Embedded,
            storage::StoreTuning::default().with_memory_budget_bytes(64 * 1024 * 1024),
            storage::backends::DurabilityMode::Immediate,
        )
        .unwrap();

        // Half for the cache; the memtable half less four 64 KiB embedded
        // arena chunks, over six write buffers.
        assert_eq!(resolved.engine.get_block_cache_size(), 32 * 1024 * 1024);
        assert_eq!(
            resolved.engine.get_write_buffer_size(),
            (32 * 1024 * 1024 - 4 * 64 * 1024) / 6
        );
        assert!(resolved.engine.get_cache_index_and_filter_blocks());
    }

    #[test]
    fn store_tuning_over_explicit_regolith_options_is_refused() {
        let refused = |profile, tuning| {
            super::resolve_regolith_options(
                Some(storage::RegolithStoreOptions::embedded()),
                profile,
                tuning,
                storage::backends::DurabilityMode::Immediate,
            )
            .unwrap_err()
            .to_string()
        };
        let budget = storage::StoreTuning::default().with_memory_budget_bytes(1);
        for message in [
            refused(super::StoreProfile::Server, budget),
            refused(
                super::StoreProfile::Embedded,
                storage::StoreTuning::default(),
            ),
        ] {
            assert!(
                message.contains(
                    "store tuning and a store profile do not apply over explicit regolith options"
                ),
                "{message}"
            );
        }
    }

    /// The refusal holds whichever store the node opens: an on-disk one, and a
    /// memory one, whose options never read the explicit ones.
    #[test]
    fn a_node_refuses_tuning_over_explicit_options_on_disk_and_in_memory() {
        workers::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let builder = || {
                crate::Node::builder()
                    .with_regolith_options(storage::RegolithStoreOptions::embedded())
                    .with_store_memory_budget(64 * 1024 * 1024)
            };
            for (store, built) in [
                ("on disk", builder().data_path(dir.path()).build().await),
                ("in memory", builder().build().await),
            ] {
                let message = built.err().map(|error| error.to_string());
                assert!(
                    message.as_deref().is_some_and(|message| message.contains(
                        "store tuning and a store profile do not apply over explicit regolith options"
                    )),
                    "{store}: {message:?}"
                );
            }
        })
        .unwrap();
    }

    #[test]
    fn a_memory_store_refuses_a_profile_other_than_the_server() {
        let message = super::memory_store_options(
            super::StoreProfile::Embedded,
            storage::StoreTuning::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            message.contains("store profile embedded sizes an on-disk store"),
            "{message}"
        );
        super::memory_store_options(super::StoreProfile::Server, storage::StoreTuning::default())
            .unwrap();
    }

    #[test]
    fn node_builder_accepts_query_timeout() {
        let timeout = std::time::Duration::from_secs(45);
        let builder = crate::Node::builder().with_query_timeout(timeout);

        assert_eq!(builder.config.query_timeout, Some(timeout));
    }
}
