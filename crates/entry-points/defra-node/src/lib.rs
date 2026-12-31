//! Reusable embedded DefraDB node builder.
//!
//! Wraps defradb.rs library crates behind a clean builder API so that
//! downstream binaries can embed a DefraDB instance without duplicating
//! wiring code.
//!
//! P2P runs over pinc (`defra-pinc`).
//!
//! ## Cargo features
//!
//! - `native` — native host (event channel and provider-backed embeddings).
//!   Default-on.
//! - `vera` — on-chain document ACP. Default-on. Omit for local-only ACP.
//! - `wasmtime-runtime` — Lens WASM execution. Default-on. Without it,
//!   [`Node::set_migration`] returns an explicit error.
//! - `p2p` — pinc replication. Implies `native`.
//! - `system-keyring` — the OS keyring backend for the peer keyring.
//! - `http` — GraphQL HTTP server.
//! - `otel` — OpenTelemetry exporter.
//!
//! ## Who a call acts as, and in which transaction
//!
//! [`Node`] acts as the node's own principal. [`Node::with_identity`] and
//! [`Node::anonymous`] scope it to a caller, and [`Node::new_txn`] or
//! [`Node::with_transaction`] to an explicit transaction, which offers only
//! the operations that run in one:
//!
//! ```no_run
//! # async fn example(node: &defra_node::Node, user: identity::Did) -> defra_node::Result<()> {
//! node.add_collection("type User { name: String }").await?;
//! let txn = node.with_identity(user).new_txn(false).await?;
//! txn.add_view("User { name }", "type UserView { name: String }", None)
//!     .await?;
//! txn.commit().await
//! # }
//! ```

// The next trait solver goes deeper than the default limit of 128 to prove `Send` for the future that builds the node
// in the first `edge.spawn` of `client_signed_gents_agent_commits_before_http_relationship_grants`.
#![cfg_attr(test, recursion_limit = "256")]

#[cfg(feature = "p2p")]
mod access_hooks;
mod acp_ops;
#[cfg(feature = "vera")]
mod acp_provider;
mod assemble;
#[cfg(not(target_arch = "wasm32"))]
mod background_tasks;
mod benchmark_data_gen;
mod benchmark_queries;
mod benchmark_stats;
#[doc(hidden)]
pub mod benchmark_support;
pub mod coding_search;
pub mod config;

mod db_impls;
pub mod dense_search;
mod embedded_signer;
#[cfg(feature = "embedded-vera")]
mod embedded_vera;
mod erased;
#[cfg(feature = "embedded-vera")]
pub use embedded_vera::{read_embedded_validator_transport_key, EmbeddedVeraRecovery};
#[cfg(feature = "embedded-vera")]
mod embedded_vera_config;
#[cfg(feature = "embedded-vera")]
mod embedded_vera_devices;
#[cfg(feature = "embedded-vera")]
mod embedded_vera_switch;
mod error;
#[cfg(all(feature = "vera", not(target_arch = "wasm32")))]
mod foreign_policies;
mod genesis_readers;
#[cfg(feature = "managed-p2p")]
mod managed_p2p;
mod network;
mod node_acp;
mod node_builder;
mod node_core;
mod node_identity;

mod ops;
#[cfg(feature = "vera")]
mod owed_drainer;
#[cfg(test)]
mod storage_open_tests;
pub use node_core::IndexListing;
pub use ops::EncryptedIndexListing;
#[cfg(feature = "p2p")]
mod p2p_runtime;
#[cfg(feature = "p2p")]
mod peer_key;
mod peer_keyring;
#[cfg(feature = "p2p")]
mod pinc_runtime;
#[cfg(not(target_arch = "wasm32"))]
mod purge;
mod request_path;
mod scope;
mod signed_query;
mod signer_credential;
mod start_peer_key;
#[cfg(feature = "p2p")]
mod stream_protocols;
mod transaction;
#[cfg(feature = "vera")]
mod vera_config;
pub mod version;

/// Run an async block returning [`crate::Result`] on `pool`, mapping worker
/// transport failures through [`crate::Error::worker_pool_call`].
macro_rules! run_on_pool {
    ($pool:expr, $body:expr) => {{
        let result: crate::Result<_> =
            match workers::run_on($pool, workers::Target::LeastLoaded, move || $body).await {
                Ok(res) => res,
                Err(err) => Err(crate::Error::worker_pool_call(err)),
            };
        result
    }};
}
pub(crate) use run_on_pool;

use std::sync::Arc;
use std::time::Duration;

use defra_core::RequestContext;

#[cfg(feature = "p2p")]
pub use access_hooks::AccessHooks;
/// Re-exported so callers can name `Arc<dyn DocumentACP>` (the type
/// [`Node::document_acp`] returns) without depending on `acp` directly.
pub use acp::nac::NodePermission;
pub use acp::ReplicaGrant;
pub use acp::{AssignmentPosition, AssignmentQuery, CertifiedAssignments};
pub use acp::{DocumentACP, DocumentPermission, Identity as AcpIdentity, PolicyNonce};
pub use acp_ops::transactional::RelationshipChange;
#[cfg(feature = "vera")]
pub use acp_provider::DocumentAcpProvider;
#[cfg(not(target_arch = "wasm32"))]
pub use background_tasks::BackgroundTasks;
pub use coding_search::{
    CodingHybridSearchHit, CodingHybridSearchRequest, CodingHybridSearchResponse,
    CodingSearchTarget,
};
#[cfg(feature = "http")]
pub use config::HttpConfig;
#[cfg(feature = "p2p")]
pub use config::PeerKeySource;
#[cfg(feature = "p2p")]
pub use config::PincConfig;
#[cfg(feature = "p2p")]
pub use config::ReplicatorChangeGateHandle;
#[cfg(feature = "p2p")]
pub use config::SyncTuning;
pub use config::{
    ActionStartGateHandle, BackupExportGateHandle, CommitGateHandle, CompiledQueryGateHandle,
    DocumentAcpConfig, IndexBuildGateHandle, NodeConfig, NodeSigning, Persistence,
    ReplicationFilterHandle, SigningKey, TransportConfig,
};
/// The hook [`NodeBuilder::with_backup_export_gate`] takes.
pub use db::backup::{ExportGate, ExportStep};
/// The hook [`NodeBuilder::with_compiled_query_gate`] takes, and the stop a gated round waits on.
pub use db::compiled_queries::{CompiledQueryGate, CompiledQueryGateWait, QueryGateStop};
/// The hook [`NodeBuilder::with_index_build_gate`] takes.
pub use db::index::build_gate::{GateWait, IndexBuildGate};
pub use db::merge::{ReplicaOwnership, ReplicaRegistration};
/// The hook [`NodeBuilder::with_action_start_gate`] takes.
pub use db::{ActionStartGate, ActionStartWait};
pub use db::{CommitGate, CommitWait, TxnOwnership};
#[cfg(feature = "p2p")]
pub use defra_p2p_adapter::{
    ApplicationTopicMessage as P2pTopicMessage,
    ApplicationTopicSubscription as P2pTopicSubscription, TopicPublishers as P2pTopicPublishers,
};
#[cfg(feature = "managed-p2p")]
pub use defra_p2p_adapter::{
    ReplicationFilter, ReplicationFilters, ReplicatorPushOptions, ReplicatorPushOptionsState,
    TransportPeerId,
};
#[cfg(feature = "p2p")]
pub use defra_p2p_adapter::{ReplicatorChange, ReplicatorChangeGate, ReplicatorChangeWait};
/// The pinc transport crate whose types `PincConfig` and the stream
/// protocol API name (`PincAllowlistConfig`, `StreamProtocol`,
/// `StreamHandler`, `parse_public_peer_addr`, ...), so an embedder needs no
/// dependency of its own pinned to the same revision.
#[cfg(feature = "p2p")]
pub use defra_pinc;
/// Runs a pinc hub, which pinc topics travel through, and with
/// [`PincHubConfig::relay`] the sessions of members that cannot reach each
/// other directly.
#[cfg(feature = "pinc-hub")]
pub use defra_pinc::{spawn_hub as spawn_pinc_hub, HubConfig as PincHubConfig};
pub use dense_search::{DenseHybridSearchHit, DenseHybridSearchRequest, DenseHybridSearchResponse};
pub use embedded_signer::{EmbeddedSigner, EmbeddedSignerError};
#[cfg(feature = "embedded-vera")]
pub use embedded_vera_config::{
    EmbeddedVeraActor, EmbeddedVeraConfig, EmbeddedVeraDeployment, EmbeddedVeraDevice,
    EmbeddedVeraNode, EmbeddedVeraPolicy, EmbeddedVeraTransport, EmbeddedVeraTrust,
};
pub use error::{Error, Result};
pub use events::EventName;
pub use genesis_readers::GenesisReaders;
pub use keyring;
pub use keyring::Keyring;
pub use lens::{LensConfig, LensModule, TransformId};
#[cfg(feature = "managed-p2p")]
pub use managed_p2p::{ManagedP2PSystem, ShutdownHandle};
pub use node_builder::{NodeBuilder, StorageBackend, StoreProfile};
pub use peer_keyring::PeerKeyring;
#[cfg(not(target_arch = "wasm32"))]
pub use purge::PurgeHandler;
pub use query::owners::{DocumentAccessDecision, DocumentAccessMode};
pub use query::sagax_bridge::CompiledQueryStats;
pub use query::QueryLimits;
pub use query::{QueryExecutor, QueryRequest, QueryResponse, TransactionHandle};
pub use schema::CollectionVersion;
pub use scope::{ActingFor, ScopedNode, TxnNode};
pub use signer_credential::SignerCredential;
pub use start_peer_key::StartPeerKey;
#[cfg(not(target_arch = "wasm32"))]
pub use storage::WipeTarget;
#[cfg(feature = "p2p")]
pub use stream_protocols::{MakeHandler, NodeHandle, StreamContext};
pub use telemetry::{ConflictMetricsSnapshot, RetryLayerSnapshot};
#[cfg(feature = "otel")]
pub use telemetry::{TelemetryConfig, TelemetryHandle};
#[cfg(feature = "vera")]
pub use vera::vera_rs::ForeignHomeTrust;
#[cfg(feature = "vera")]
pub use vera::vera_rs::Mldsa65FinalityConfig;
#[cfg(feature = "vera")]
pub use vera::ForeignHome;
#[cfg(feature = "vera")]
pub use vera_config::{VeraActor, VeraConfig};
/// The embedded Vera host's deployment, device, term certificate, and
/// switch types.
#[cfg(feature = "embedded-vera")]
pub use vera_embedded;
pub use zeroize::Zeroizing;

use network::NodeEdge;

/// An embedded DefraDB node with query execution and event subscription.
///
/// Its state sits behind a trait object declared `Send + Sync`, so a crate
/// that names `Node` in a `Send` or `Sync` bound does not walk its fields.
pub struct Node(erased::Erased<NodeState>);

const _: () = {
    const fn assert_send_sync<T>()
    where
        T: Send + Sync,
    {
    }
    assert_send_sync::<Node>();
    assert_send_sync::<erased::Erased<std::rc::Rc<()>>>();
};

impl Node {
    pub(crate) fn from_state(state: NodeState) -> Self {
        Self(erased::Erased::new(state))
    }

    /// Borrow the erased state. Do not hold across an `.await`: capturing
    /// `&NodeState` in a future re-exposes its fields to `Send` checks.
    pub(crate) fn state(&self) -> &NodeState {
        self.0.get()
    }

    #[cfg(test)]
    pub(crate) fn state_mut(&mut self) -> &mut NodeState {
        self.0.get_mut()
    }
}

pub(crate) struct NodeState {
    // Fields drop in declaration order. Refuse new stream requests before
    // tearing down the executor, network, or the peer that owns the handler.
    #[cfg(feature = "p2p")]
    _stream_node_stop: stream_protocols::StopOnDrop,
    database: Arc<db::DB>,
    /// The cutters this node cuts `@chunk` fields with, the ones it registered
    /// as WASM modules included.
    cutters: Arc<db::chunk::NodeCutters>,
    txn_registry: Arc<db::DbTransactionRegistry>,
    nac_manager: Arc<dyn db::NacManagerApi>,
    local_zanzibar_store: Option<Arc<dyn acp::ZanzibarStore>>,
    #[cfg(feature = "vera")]
    vera_acp: Option<Arc<vera::VeraDocumentACP>>,
    query_limits: QueryLimits,
    runner: Arc<dyn QueryExecutor>,
    #[cfg(feature = "http")]
    rest: Arc<dyn query::rest::RestOperations>,
    event_bus: Arc<dyn events::Bus>,
    schema_ops: db_impls::DbSchemaOps,
    block_ops: db_impls::DbBlockOps,
    acp_ops: Arc<dyn acp_ops::AcpOps>,
    document_acp: Arc<dyn acp::DocumentACP>,
    embedding_config: db::EmbeddingClientConfig,
    node_identity_did: Option<String>,
    /// Whether the node signs the blocks it writes with its identity; false
    /// for an identity-only node ([`NodeBuilder::with_identity_only`]).
    node_signs: bool,
    /// The identity the node acts as when a caller names none: its own DID
    /// when it signs with it, `None` on an identity-only node. It is the
    /// default query actor, the principal of [`Node::node_context`] and so the
    /// owner of the transactions the node begins.
    node_query_identity: Option<identity::Did>,
    /// The node's share of the network runtime; `None` when the node has
    /// no network work and was given no runtime.
    network: Option<NodeEdge>,
    /// The database's worker pool: the node's data-path calls run there.
    pool: Option<workers::Pool>,
    /// The Vera node this node runs for document ACP. Shutdown stops it; a
    /// node dropped without [`Node::shutdown`] drops it here, which tells it
    /// to stop and waits for nothing.
    #[cfg(feature = "embedded-vera")]
    embedded_vera: Option<vera_embedded::HostedNode>,
    #[cfg(feature = "embedded-vera")]
    embedded_vera_trust: Option<EmbeddedVeraTrust>,
    #[cfg(feature = "embedded-vera")]
    embedded_vera_rpc_addr: Option<std::net::SocketAddr>,
    /// Document ACP is a remote provider: its calls reach the network, so
    /// they stay where they are made.
    remote_acp: bool,
    #[cfg(not(target_arch = "wasm32"))]
    transaction_stats: Option<storage::TransactionStatsHandle>,
    /// Vector index rebuild, downsample view refresh, Prolly node reclaim,
    /// parked-block replay, the Vera redrive and the HTTP transaction sweep.
    /// Dropping the set aborts the tasks and releases their storage handles.
    #[cfg(not(target_arch = "wasm32"))]
    background_tasks: Arc<BackgroundTasks>,
    /// The compiled queries' runtime; its job task and sharing task are in `background_tasks`.
    #[cfg(not(target_arch = "wasm32"))]
    compiled_queries: Option<Arc<query::sagax_bridge::SagaxRuntime>>,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    prolly_reclaim: Arc<background_tasks::ReclaimLifecycle>,
    #[cfg(feature = "managed-p2p")]
    p2p: Option<Arc<ManagedP2PSystem>>,
    #[cfg(feature = "p2p")]
    stream_node: Arc<NodeHandle>,
    /// Application-owned raw topics on the pinc peer.
    #[cfg(feature = "p2p")]
    application_topics: Option<defra_p2p_adapter::ApplicationTopics>,
    /// Takes the node's purge requests to its handler.
    #[cfg(not(target_arch = "wasm32"))]
    purge: Arc<purge::PurgeGate>,
    /// What [`Node::shutdown_and_wipe`] wipes.
    #[cfg(not(target_arch = "wasm32"))]
    wipe_target: storage::WipeTarget,
    /// Idempotency guard for [`Node::shutdown`]: set by its first caller.
    shutdown_started: Arc<std::sync::atomic::AtomicBool>,
    /// Set once the teardown has finished.
    shutdown_finished: std::sync::atomic::AtomicBool,
    /// The teardown failure, kept so concurrent and later callers see it.
    shutdown_failure: regolith::sync::OnceCell<String>,
    /// Wakes concurrent shutdown callers once teardown is complete.
    shutdown_notify: regolith::sync::Notify,
    #[cfg(feature = "otel")]
    telemetry: kovan_queue::seg_queue::SegQueue<TelemetryHandle>,
    /// Keeps the key the node made or loaded in the signing store while the
    /// node lives. Declared last, so it drops last: a node dropped without
    /// [`Node::shutdown`] keeps its key until its workers, background tasks
    /// and P2P are gone.
    _signing_key_hold: Option<defra_core::signing::IdentityHold>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
struct TransactionCleanupConfig {
    max_idle_age: Duration,
    sweep_interval: Duration,
}

#[cfg(feature = "otel")]
fn single_slot<T>(value: Option<T>) -> kovan_queue::seg_queue::SegQueue<T>
where
    T: 'static,
{
    let slot = kovan_queue::seg_queue::SegQueue::new();
    if let Some(value) = value {
        slot.push(value);
    }
    slot
}

trait VerifiedClientGraph {
    fn signer_did(&self) -> &str;
    fn doc_id(&self) -> &str;
    fn matches_mutation(&self, mutation: &query::mapper::Mutation) -> bool;
    fn signing_config_for_execution(
        &self,
    ) -> (
        defra_core::signing::SigningConfig,
        db::block::builder::VerifiedSignatureReceipt,
    );
}

impl VerifiedClientGraph for db::block::builder::VerifiedClientCreate {
    fn signer_did(&self) -> &str {
        self.signer_did()
    }
    fn doc_id(&self) -> &str {
        self.doc_id()
    }
    fn matches_mutation(&self, mutation: &query::mapper::Mutation) -> bool {
        self.matches_mutation(mutation)
    }
    fn signing_config_for_execution(
        &self,
    ) -> (
        defra_core::signing::SigningConfig,
        db::block::builder::VerifiedSignatureReceipt,
    ) {
        self.signing_config_for_execution()
    }
}

impl VerifiedClientGraph for db::block::builder::VerifiedClientMutation {
    fn signer_did(&self) -> &str {
        self.signer_did()
    }
    fn doc_id(&self) -> &str {
        self.doc_id()
    }
    fn matches_mutation(&self, mutation: &query::mapper::Mutation) -> bool {
        self.matches_mutation(mutation)
    }
    fn signing_config_for_execution(
        &self,
    ) -> (
        defra_core::signing::SigningConfig,
        db::block::builder::VerifiedSignatureReceipt,
    ) {
        self.signing_config_for_execution()
    }
}

impl Node {
    /// Start building a new node.
    pub fn builder() -> NodeBuilder {
        NodeBuilder::default()
    }

    /// Execute a GraphQL query or mutation.
    ///
    /// A configured node identity is used as the document ACP actor, except on
    /// an identity-only node, where the request acts as no one. Prepared
    /// requests with an explicit identity retain that actor instead.
    pub async fn execute(&self, query_str: &str) -> QueryResponse {
        self.execute_request_once(QueryRequest::new(query_str))
            .await
    }

    /// Execute a prepared query request once, resolving external inputs between attempts.
    ///
    /// Storage conflicts are returned to the caller. Eligible implicit mutations
    /// retry inside the engine-owned transaction boundary.
    ///
    /// A caller's key on the request ([`EmbeddedSigner::attach`]) signs in
    /// place of the node's. The request must name that key's DID as its actor,
    /// native ACP authorizes that actor, and the node's principal (its DID, or
    /// no one on an identity-only node) stays the transaction principal. This
    /// trusted embedded capability does not authenticate an HTTP caller.
    pub async fn execute_request(&self, request: QueryRequest) -> QueryResponse {
        self.execute_prepared_request(request, None).await
    }

    async fn execute_request_once(&self, request: QueryRequest) -> QueryResponse {
        self.execute_prepared_request(request, None).await
    }

    /// [`Self::execute_request`] in `txn_handle`, if given, as a request of
    /// its own.
    pub(crate) async fn execute_prepared_request(
        &self,
        request: QueryRequest,
        txn_handle: Option<TransactionHandle>,
    ) -> QueryResponse {
        self.request_path().execute(request, txn_handle).await
    }

    /// This node's request path, borrowed.
    fn request_path(&self) -> request_path::RequestPath<'_> {
        let state = self.state();
        request_path::RequestPath {
            runner: &state.runner,
            node_signs: state.node_signs,
            node_identity_did: state.node_identity_did.as_deref(),
            node_query_identity: state.node_query_identity.as_ref(),
            requests: state.network.as_ref().map(NodeEdge::requests),
        }
    }

    /// Runs in-process work that may write as a task of the node's request
    /// scope, as a signed query runs: admitted and counted until it ends, with
    /// no deadline of its own, so shutdown drains it before P2P stops
    /// recording head markers, refused once shutdown stops admitting requests,
    /// and run to its end if its caller stops waiting. A node with no network
    /// has no P2P, and runs it in place.
    async fn as_request<F>(&self, work: F) -> std::result::Result<F::Output, edge::EdgeError>
    where
        F: std::future::Future + defra_core::thread_bounds::MaybeSend + 'static,
        F::Output: defra_core::thread_bounds::MaybeSend + 'static,
    {
        self.request_path().admitted(work).await
    }

    /// The database's worker pool, when one is running.
    pub(crate) fn pool(&self) -> Option<&workers::Pool> {
        self.state().pool.as_ref()
    }

    /// The worker pool for document ACP calls: the database's pool when the
    /// ACP is the node's own store, `None` when the ACP is a remote provider.
    pub(crate) fn acp_pool(&self) -> Option<&workers::Pool> {
        (!self.state().remote_acp)
            .then_some(self.state().pool.as_ref())
            .flatten()
    }

    /// The context the node's own operations run in, and the owner of the
    /// transactions it begins: the node's principal (`node_principal`)
    /// acts in it. On a node that acts as its identity, DB-layer NAC checks
    /// resolve to the node itself (which holds full access). Without a node
    /// identity, or on an identity-only node, it is [`RequestContext::ambient`]
    /// and NAC checks the node's own operations as anonymous, as Go's node
    /// checks a call that names no identity.
    ///
    /// An embedder reads node-ACP-gated P2P information as the node through
    /// the unscoped node, as with [`Node::peer_info`].
    pub(crate) fn node_context(&self) -> RequestContext {
        let context = RequestContext::ambient();
        match self.node_principal() {
            Some(did) => context.with_identity(Some(did)),
            None => context,
        }
    }

    /// The identity the node acts as when a caller names none: its DID on a
    /// node that signs with it, no one on an identity-only node or a node
    /// without an identity.
    fn node_principal(&self) -> Option<String> {
        self.state()
            .node_query_identity
            .as_ref()
            .map(ToString::to_string)
    }

    /// The node's identity DID, when configured: the DID it signs with, or
    /// on an identity-only node the DID it keeps for P2P, the KMS and NAC
    /// without signing.
    pub fn node_identity_did(&self) -> Option<&str> {
        self.state().node_identity_did.as_deref()
    }

    /// Ensure a named nonunique ordinary index, preserving the collection's
    /// version and documents. Readiness is reported only after backfill; an
    /// existing unfinished or failed backfill returns an error.
    pub async fn ensure_ordinary_index(
        &self,
        collection: &str,
        name: &str,
        fields: Vec<schema::IndexedFieldDescription>,
    ) -> Result<schema::IndexDescription> {
        let (ops, context) = (self.state().schema_ops.clone(), self.node_context());
        let (collection, name) = (collection.to_owned(), name.to_owned());
        run_on_pool!(self.pool(), async move {
            ops.ensure_ordinary_index(&context, &collection, &name, fields)
                .await
        })
    }

    /// List the names of every active collection known to the node.
    ///
    /// Useful for idempotent schema-bootstrap flows that need to decide whether
    /// to call [`Self::add_collection`] (create) or [`Self::patch_collection`] (evolve).
    pub fn list_collections(&self) -> Result<Vec<String>> {
        self.state().schema_ops.list_collections()
    }

    /// Fetch the active schema definition for a collection by name.
    ///
    /// Returns `Ok(None)` if no active collection with that name exists.
    pub fn get_collection(&self, name: &str) -> Result<Option<CollectionVersion>> {
        self.state().schema_ops.get_collection(name)
    }

    /// Fetch a collection schema by its version ID, including inactive versions.
    ///
    /// Searches both the in-memory cache (active versions) and the underlying
    /// systemstore (all stored versions), so callers can inspect the history
    /// of a patched collection.
    pub async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> Result<Option<CollectionVersion>> {
        let (ops, version) = (self.state().schema_ops.clone(), version_id.to_owned());
        run_on_pool!(self.pool(), async move {
            ops.get_collection_by_version_id(&version).await
        })
    }

    /// Return every collection version known to the node, active and inactive.
    pub async fn get_all_collection_versions(&self) -> Result<Vec<CollectionVersion>> {
        let ops = self.state().schema_ops.clone();
        run_on_pool!(self.pool(), async move {
            ops.get_all_collection_versions().await
        })
    }

    /// Subscribe to DefraDB events. The subscription ends when the node shuts
    /// down: [`Node::shutdown`] closes the event bus.
    pub fn subscribe(&self, event_names: &[EventName]) -> events::Subscription {
        self.state().event_bus.subscribe(event_names)
    }

    /// Subscribe to bounded current-state invalidations without retaining every
    /// historical revision. Subscribe before the initial query to avoid gaps.
    pub fn subscribe_document_changes(&self) -> events::DocumentChangeSubscription {
        self.state().event_bus.subscribe_document_changes()
    }

    /// [`Self::subscribe_document_changes`] limited to the given collections,
    /// identified by [`CollectionVersion::collection_id`], which is stable
    /// across schema versions. Updates elsewhere neither wake the subscription
    /// nor push it into `resync_required`.
    pub fn subscribe_collection_changes(
        &self,
        collection_ids: impl IntoIterator<Item = String>,
    ) -> events::DocumentChangeSubscription {
        self.state()
            .event_bus
            .subscribe_collection_changes(collection_ids.into_iter().collect())
    }

    #[cfg(feature = "p2p")]
    fn application_topics(&self) -> Result<&defra_p2p_adapter::ApplicationTopics> {
        self.state()
            .application_topics
            .as_ref()
            .ok_or(Error::P2pTopicTransport)
    }

    /// The largest application P2P topic payload, in bytes: one pinc topic
    /// message.
    #[cfg(feature = "p2p")]
    pub fn max_p2p_topic_payload(&self) -> Result<usize> {
        Ok(self.application_topics()?.max_payload())
    }

    /// Subscribe to the application P2P topic `topic` over pinc, accepting
    /// messages only from `publishers`.
    ///
    /// The wire topic is namespaced as `/defra-app/<topic>`, away from every
    /// DefraDB document, collection and KMS topic. Each delivered message
    /// names the pinc identity that published it. A message from a peer the
    /// allow-list does not name is dropped on this node and counted
    /// ([`P2pTopicSubscription::refused_publishers`]). Once the node shuts
    /// down, the subscription's `recv` returns what it already holds and then
    /// `None`, and a new subscription is refused.
    #[cfg(feature = "p2p")]
    pub async fn subscribe_p2p_topic(
        &self,
        topic: &str,
        publishers: P2pTopicPublishers,
    ) -> Result<P2pTopicSubscription> {
        self.application_topics()?
            .subscribe(topic, publishers)
            .await
            .map_err(Error::P2pTopic)
    }

    /// Publish `payload` on the application P2P topic `topic` over pinc.
    ///
    /// The payload is limited by [`Self::max_p2p_topic_payload`].
    #[cfg(feature = "p2p")]
    pub async fn publish_p2p_topic(&self, topic: &str, payload: Vec<u8>) -> Result<()> {
        self.application_topics()?
            .publish(topic, payload)
            .await
            .map(|_| ())
            .map_err(Error::P2pTopic)
    }

    async fn begin_owned_transaction(
        &self,
        context: RequestContext,
        readonly: bool,
    ) -> query::Result<transaction::OwnedTransaction> {
        let runner = Arc::clone(&self.state().runner);
        self.as_request(async move {
            let handle = runner.begin_txn_as(&context, readonly).await?;
            Ok(transaction::OwnedTransaction::new(runner, handle))
        })
        .await
        .unwrap_or_else(|error| Err(refused_transaction(error, "begun").into()))
    }

    /// Access the raw query executor for advanced use.
    ///
    /// Calling `execute` or `execute_in_txn` on this executor bypasses the
    /// node's signing context and default ACP identity. Use [`Self::execute`]
    /// or [`TxnNode::execute_request`] for document reads and writes.
    pub fn runner(&self) -> &Arc<dyn QueryExecutor> {
        &self.state().runner
    }

    /// Access the event bus directly.
    pub fn event_bus(&self) -> &Arc<dyn events::Bus> {
        &self.state().event_bus
    }

    /// Access the raw document ACP handle (Go: `node.DB.DocumentACP()`).
    ///
    /// This is an escape hatch for policy and relationship operations the node
    /// does not wrap. It bypasses node access control and the collection-policy
    /// lookup, so standard flows belong on [`Self::add_dac_policy`],
    /// [`Self::add_dac_actor_relationship`], and
    /// [`Self::delete_dac_actor_relationship`].
    pub fn document_acp(&self) -> Arc<dyn acp::DocumentACP> {
        self.state().document_acp.clone()
    }

    /// Access the resolved node-level embedding runtime config.
    pub fn embedding_config(&self) -> &db::EmbeddingClientConfig {
        &self.state().embedding_config
    }

    /// What the node's compiled queries have done since it started, or `None`
    /// when the node runs without them.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn compiled_query_stats(&self) -> Option<CompiledQueryStats> {
        self.state()
            .compiled_queries
            .as_ref()
            .map(|runtime| runtime.stats())
    }

    /// Capture backend-neutral transaction conflict and commit-gate diagnostics.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn transaction_stats(&self) -> Option<storage::TransactionStatsSnapshot> {
        self.state()
            .transaction_stats
            .as_ref()
            .map(storage::TransactionStatsHandle::snapshot)
    }

    /// Capture process-lifetime transaction retry and client escape counters.
    pub fn conflict_metrics(&self) -> ConflictMetricsSnapshot {
        telemetry::conflict_metrics_snapshot()
    }

    /// Access P2P operations (if P2P is enabled and configured).
    #[cfg(feature = "managed-p2p")]
    pub fn p2p(&self) -> Option<&dyn defra_p2p_adapter::P2POperations> {
        self.state()
            .p2p
            .as_deref()
            .map(|system| system.ops().as_ref())
    }

    /// Cloneable P2P operations handle for background tasks.
    #[cfg(feature = "managed-p2p")]
    pub fn p2p_arc(&self) -> Option<Arc<dyn defra_p2p_adapter::P2POperations>> {
        self.state()
            .p2p
            .as_ref()
            .map(|system| Arc::clone(system.ops()))
    }

    /// The managed P2P system: transport kind, replicator push options, the
    /// retry trigger and the management requester.
    #[cfg(feature = "managed-p2p")]
    pub fn p2p_system(&self) -> Option<&Arc<ManagedP2PSystem>> {
        self.state().p2p.as_ref()
    }

    /// The database the node runs on.
    pub fn database(&self) -> &Arc<db::DB> {
        &self.state().database
    }

    /// The cutters this node's users registered, and the one a definition's
    /// `@chunk(cutter:)` resolves against.
    pub fn cutters(&self) -> &Arc<db::chunk::NodeCutters> {
        &self.cutters
    }

    /// Registers a WASM module as the `@chunk` cutter `name` at `version`, and returns
    /// the hash a definition records: a module outlives the transactions it cuts for.
    pub fn add_cutter(&self, name: &str, version: u32, bytes: &[u8]) -> crate::Result<String> {
        Ok(self.cutters.register(name, version, bytes)?)
    }

    /// The registry of the node's explicit transactions.
    pub fn txn_registry(&self) -> &Arc<db::DbTransactionRegistry> {
        &self.state().txn_registry
    }

    /// The node access control manager: off until enabled.
    ///
    /// The embedded HTTP server decides when the node is built whether its
    /// edge routes check node ACP, as `defradb start` does at startup: they do
    /// once node ACP was enabled through the builder or by an earlier run on
    /// the same store. Enabling it here on a node built without it guards the
    /// database now and the edge routes from the next build.
    pub fn nac_manager(&self) -> &Arc<dyn db::NacManagerApi> {
        &self.state().nac_manager
    }

    /// The local document-ACP policy store; `None` under Vera ACP.
    pub fn local_zanzibar_store(&self) -> Option<&Arc<dyn acp::ZanzibarStore>> {
        self.state().local_zanzibar_store.as_ref()
    }

    /// The Vera document ACP; `None` under local ACP.
    #[cfg(feature = "vera")]
    pub fn vera_acp(&self) -> Option<&Arc<vera::VeraDocumentACP>> {
        self.state().vera_acp.as_ref()
    }

    /// What another node of the same account needs to verify against the
    /// Vera deployment this node runs; `None` when it runs none.
    #[cfg(feature = "embedded-vera")]
    pub fn embedded_vera_trust(&self) -> Option<&EmbeddedVeraTrust> {
        self.state().embedded_vera_trust.as_ref()
    }

    /// The Vera node this node runs for document ACP, for a host that moves
    /// the deployment's active role between the account's devices
    /// ([`EmbeddedVeraDevice`]). Document ACP reaches whichever node a switch
    /// leaves running. `None` when this node runs no Vera node.
    #[cfg(feature = "embedded-vera")]
    pub fn embedded_vera(&self) -> Option<&EmbeddedVeraNode> {
        self.state().embedded_vera.as_ref()
    }

    /// The address bound at startup when the hosted Vera deployment serves JSON-RPC.
    #[cfg(feature = "embedded-vera")]
    pub fn embedded_vera_rpc_addr(&self) -> Option<std::net::SocketAddr> {
        self.state().embedded_vera_rpc_addr
    }

    /// The address the hosted Vera node's consensus listener is bound to,
    /// with the port the system chose for port 0
    /// ([`EmbeddedVeraNode::consensus_addr`]): where the account's other
    /// devices reach it, unless [`EmbeddedVeraConfig::dialable`] announces
    /// another address. A switch keeps it. `None` when this node runs no
    /// Vera node.
    #[cfg(feature = "embedded-vera")]
    pub fn embedded_vera_consensus_addr(&self) -> Option<std::net::SocketAddr> {
        self.state()
            .embedded_vera
            .as_ref()
            .map(vera_embedded::HostedNode::consensus_addr)
    }

    /// How many registrations and relationship changes this node still owes
    /// its external document ACP provider, split between retryable and parked
    /// entries. Returns zeros under local ACP.
    pub async fn owed_acp_count(&self) -> Result<acp::OwedCount> {
        let acp = Arc::clone(&self.state().document_acp);
        run_on_pool!(self.acp_pool(), async move { Ok(acp.owed_count().await?) })
    }

    /// The limits queries on this node run under.
    pub fn query_limits(&self) -> QueryLimits {
        self.state().query_limits
    }

    /// The tasks the node owns; stopping them frees the database to close.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn background_tasks(&self) -> Arc<BackgroundTasks> {
        Arc::clone(&self.state().background_tasks)
    }

    /// Returns true once [`Node::shutdown`] has been initiated; it
    /// does not say the teardown has finished.
    pub fn is_shutdown(&self) -> bool {
        self.state()
            .shutdown_started
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Authorize a peer to open an inbound P2P connection to this node while
    /// it is running, without a restart.
    ///
    /// Widens who may connect in: it does not itself dial, connect to, or
    /// disconnect from the peer, and it is a no-op when the active transport
    /// already accepts every inbound peer. Returns an error if P2P is not
    /// enabled, or if the active transport has no concept of an inbound
    /// allowlist.
    #[cfg(feature = "managed-p2p")]
    pub async fn allow_p2p_peer(&self, peer_id: &str) -> Result<()> {
        let ops = self.p2p().ok_or(Error::P2pDisabled)?;
        let peer_id =
            defra_p2p_adapter::TransportPeerId::new(peer_id).map_err(Error::InvalidPeerId)?;
        ops.allow_peer(&peer_id).await.map_err(Error::PeerAuthorize)
    }

    /// Bar a peer from this node in both directions, while it is running and
    /// without a restart. This is the shape a device logout takes.
    ///
    /// Stronger than the inverse of [`Self::allow_p2p_peer`]. It refuses the
    /// peer's next inbound connection, refuses this node's own outbound dials
    /// to it, and closes every connection it currently holds, so a revoked
    /// peer can neither keep a session it already opened nor be reached for
    /// again by this node's own reconnect logic. The bar is recorded before
    /// anything is closed, so a reconnect racing this call cannot be
    /// re-admitted in between.
    ///
    /// Destructive, and not undone by `allow_p2p_peer`: the peer's replicator
    /// registration and its durable retry record are deleted, because
    /// otherwise this node would keep dialling a peer it has barred.
    /// Re-admitting the device restores its ability to connect, not its
    /// replication, which has to be added back explicitly.
    ///
    /// This does not guarantee that a request already being served over a
    /// closed connection is aborted mid-exchange.
    ///
    /// Returns an error if P2P is not enabled, or if the active transport has
    /// no concept of peer admission.
    #[cfg(feature = "managed-p2p")]
    pub async fn deny_p2p_peer(&self, peer_id: &str) -> Result<()> {
        let ops = self.p2p().ok_or(Error::P2pDisabled)?;
        let peer_id =
            defra_p2p_adapter::TransportPeerId::new(peer_id).map_err(Error::InvalidPeerId)?;
        ops.deny_peer(&peer_id).await.map_err(Error::PeerRevoke)
    }

    /// Open a stream for `protocol` to the peer `peer` and write `request` as
    /// its first message. The peer serves it if it registered `protocol` with
    /// [`NodeBuilder::with_stream_protocol`]. Finish the send half once the
    /// protocol has nothing more to send; dropping it unfinished resets the
    /// stream.
    ///
    /// `peer` is a peer ID or any address `connect_peer` takes. The stream
    /// rides the connection the two nodes share; with none open, this dials
    /// one just as `connect_peer` does, which then serves both nodes' streams.
    #[cfg(feature = "p2p")]
    pub async fn open_p2p_stream(
        &self,
        peer: &str,
        protocol: &defra_pinc::StreamProtocol,
        request: Vec<u8>,
    ) -> Result<(
        defra_pinc::ProtocolSendStream,
        defra_pinc::ProtocolRecvStream,
    )> {
        let transport = self
            .state()
            .p2p
            .as_ref()
            .ok_or(Error::P2pDisabled)?
            .pinc_transport()
            .ok_or(Error::StreamProtocolsNeedP2P)?;
        let (peer_id, addrs) = defra_pinc::parse_public_peer_addr(peer)?;
        Ok(transport
            .open_stream(&peer_id, addrs, protocol, request)
            .await?)
    }

    /// Gracefully stop background services owned by this node.
    ///
    /// **The node should not be used after this call.** When the `otel`
    /// feature is on, `shutdown` calls `TelemetryHandle::shutdown` which
    /// flushes and disables the global tracer provider. Subsequent calls
    /// that emit spans (e.g. `execute`, `add_collection`) go to a no-op
    /// tracer — they still work functionally, but observability is gone
    /// with no error surfaced. Drop the node after shutdown completes.
    ///
    /// Every step of the teardown runs; the database close error, if any, is
    /// returned once it has. With `embedded-vera`, a Vera node that did not
    /// stop is returned when the database closed cleanly; with a compiled
    /// queries cache, a close that failed is returned when both succeeded.
    /// The completed outcome is kept: a concurrent or later caller waits for
    /// the teardown and returns the same failure (as its error text), or
    /// `Ok` when it succeeded.
    pub async fn shutdown(&self) -> Result<()> {
        // The first caller tears the node down; a concurrent caller waits for
        // that teardown, so `shutdown().await` always means it has finished.
        if self
            .state()
            .shutdown_started
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.wait_for_shutdown().await;
            return self.recorded_shutdown();
        }
        self.teardown(true).await
    }

    /// The teardown [`Node::shutdown`]'s first caller runs. `compact` says
    /// whether the store is compacted as it closes: not for one about to be
    /// wiped.
    async fn teardown(&self, compact: bool) -> Result<()> {
        tracing::info!("node shutdown: begin");

        #[cfg(not(target_arch = "wasm32"))]
        self.state().background_tasks.shutdown().await;

        // Requests first: no new signed query, in-process query, transaction
        // commit or HTTP request is admitted, and those in flight finish while
        // P2P still records their writes' durable head markers.
        if let Some(network) = &self.state().network {
            network.drain_requests().await;
        }

        // The transport and the tasks around it stop next and are awaited, so
        // none still reaches storage when the drain and the close come.
        #[cfg(feature = "managed-p2p")]
        if let Some(p2p) = &self.state().p2p {
            p2p.stop_transport().await;
        }
        // An embedder may still hold a subscription: its `recv` ends now.
        #[cfg(feature = "p2p")]
        if let Some(topics) = &self.state().application_topics {
            topics.close();
        }

        // No request and no peer asks for an access decision any more, and
        // the redrive has stopped: the Vera node stops while the network
        // runtime still times the wait.
        // A failed stop is returned once the rest of the teardown has run: the
        // Vera node may still hold its directory.
        #[cfg(feature = "embedded-vera")]
        let vera_stopped = match &self.state().embedded_vera {
            Some(vera) => vera.stop().await,
            None => Ok(()),
        };
        #[cfg(feature = "embedded-vera")]
        match &vera_stopped {
            Ok(()) => tracing::info!("embedded Vera node stopped"),
            Err(error) => tracing::warn!(%error, "embedded Vera node did not stop cleanly"),
        }

        // Stop accepting the rest of the node's network work and drain what is
        // in flight.
        if let Some(network) = &self.state().network {
            network.drain().await;
        }

        // Nothing opens a transaction for the node any more: those left open
        // (a client gone mid-transaction, a commit refused above) end while
        // their owners' workers still run, so the store's close does not
        // wait out its timeout for them.
        match self
            .state()
            .txn_registry
            .cleanup_stale_transactions(Duration::ZERO)
            .await
        {
            Ok(ended) if ended.cleaned > 0 => {
                tracing::info!(
                    ended = ended.cleaned,
                    "shutdown ended transactions left open"
                );
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "shutdown could not end the transactions left open");
            }
        }

        // No request or peer opens a subscription or writes through the node
        // any more: the event bus closes, so a subscription an embedder still
        // holds ends instead of waiting for an update that cannot come.
        self.state().event_bus.close();

        // Nothing reaches the data path any more: the worker pool finishes
        // what it admitted and stops, then the store closes.
        let closed = if compact {
            self.state().database.close().await
        } else {
            self.state().database.close_without_compaction().await
        };

        // The compiled queries close after the pool stopped, not before: a round that outlasted
        // the wait in `background_tasks.shutdown` has then ended, where an earlier close would
        // meet it and be refused (`defra.node.close.releases_compiled_query_cache`, #5441). The
        // query runner still holds the runtime, so waiting for its drop would not free the
        // directory. A failure is returned after the rest of the teardown has run.
        #[cfg(not(target_arch = "wasm32"))]
        let compiled_queries_closed = match &self.state().compiled_queries {
            Some(runtime) => runtime.close().map_err(Error::from),
            None => Ok(()),
        };

        // Flush buffered spans / metrics. Done after P2P shutdown so trailing
        // shutdown spans are still captured. Go DefraDB never calls provider
        // shutdown — we don't repeat that bug.
        //
        // `handle.shutdown()` synchronously joins the SDK batch-exporter
        // thread (up to ~5 s, double with metrics), so run it on a blocking
        // thread of the network runtime rather than stalling the caller.
        #[cfg(feature = "otel")]
        if let Some(handle) = self.state().telemetry.pop() {
            let runtime = self
                .state()
                .network
                .as_ref()
                .map(|network| Ok(network.runtime().clone()))
                .unwrap_or_else(|| edge::on_demand().cloned());
            // The slot keeps the handle when the runtime refuses the work,
            // so its flush moves to a thread of its own instead of running
            // on the caller as the dropped closure's handle.
            let slot = Arc::new(single_slot(Some(handle)));
            let flushing = Arc::clone(&slot);
            let flushed = match runtime {
                Ok(runtime) => runtime
                    .spawn_blocking(move || {
                        if let Some(handle) = flushing.pop() {
                            handle.shutdown();
                        }
                    })
                    .await
                    .map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            if let Err(error) = flushed {
                tracing::warn!(%error, "telemetry did not flush on the network runtime");
            }
            if let Some(handle) = slot.pop() {
                if let Err(error) = std::thread::Builder::new()
                    .name("defra-otel-shutdown".to_string())
                    .spawn(move || handle.shutdown())
                {
                    tracing::warn!(%error, "telemetry could not start its flush thread");
                }
            }
        }

        // Last: a runtime the node started itself goes once nothing of the
        // node runs on it.
        if let Some(network) = &self.state().network {
            network.stop_owned().await;
        }

        let outcome: Result<()> = closed.map_err(Error::from);
        #[cfg(feature = "embedded-vera")]
        let outcome: Result<()> = outcome.and(vera_stopped.map_err(Error::from));
        #[cfg(not(target_arch = "wasm32"))]
        let outcome: Result<()> = outcome.and(compiled_queries_closed);
        // Kept before the waiters wake, so a concurrent or later caller
        // returns the failure instead of `Ok`.
        if let Err(error) = &outcome {
            let _ = self.state().shutdown_failure.set(error.to_string());
        }
        self.state()
            .shutdown_finished
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.state().shutdown_notify.notify_waiters();
        tracing::info!("node shutdown: complete");
        outcome
    }

    async fn wait_for_shutdown(&self) {
        loop {
            let notified = self.state().shutdown_notify.notified();
            if self
                .state()
                .shutdown_finished
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }
            notified.await;
        }
    }

    /// The outcome a caller that waited for another's teardown returns.
    fn recorded_shutdown(&self) -> Result<()> {
        match self.state().shutdown_failure.get() {
            Some(failure) => Err(Error::Shutdown(failure.clone())),
            None => Ok(()),
        }
    }
}

/// The error of a transaction step whose request task never finished. A
/// commit's task may end this way after the commit started (a shutdown cuts
/// off a running task with the same `Closed` it refuses a new one with, and a
/// panic or deadline can follow the storage commit), so a commit reports
/// `indeterminate` (`defra.txn.commit_outcome.indeterminate`), never
/// `aborted`.
fn refused_transaction(error: edge::EdgeError, step: &str) -> query::TransactionError {
    match (step, error) {
        ("committed", edge::EdgeError::Closed) => query::TransactionError::CommitUncertain(
            "the node shut down before the commit answered".to_owned(),
        ),
        ("committed", error) => {
            query::TransactionError::CommitUncertain(format!("transaction task failed: {error}"))
        }
        (_, edge::EdgeError::Closed) => query::TransactionError::Execution(format!(
            "the node is shutting down; the transaction was not {step}"
        )),
        (_, error) => {
            query::TransactionError::Execution(format!("transaction task failed: {error}"))
        }
    }
}

async fn execute_autocommit_request(
    executor: &dyn QueryExecutor,
    request: QueryRequest,
) -> QueryResponse {
    // Remote preparation is resolved outside mutation attempts. Storage and
    // business conflicts are returned after one attempt.
    let prepared = match executor.prepare_request(&request).await {
        Ok(prepared) => prepared,
        Err(error) => {
            return QueryResponse {
                data: None,
                errors: vec![query::QueryResponseError::from_query_error(error)],
                extensions: None,
            }
        }
    };
    execute_prepared_request_resolving_inputs(executor, request, prepared).await
}

async fn execute_prepared_request_resolving_inputs(
    executor: &dyn QueryExecutor,
    request: QueryRequest,
    mut prepared: Option<std::sync::Arc<query::prepared::PreparedMutations>>,
) -> QueryResponse {
    loop {
        let response = executor
            .execute_prepared(request.clone(), prepared.clone())
            .await;
        if let Some(input) = response.retry_input() {
            match executor
                .resolve_retry_input(&request, prepared.clone(), input)
                .await
            {
                Ok(Some(updated)) => {
                    prepared = Some(updated);
                    continue;
                }
                Ok(None) => {
                    return QueryResponse::error(
                        "retry input resolution returned no preparation capsule",
                    )
                }
                Err(error) => {
                    return QueryResponse::error(query::QueryResponseError::from_query_error(error))
                }
            }
        }
        return response;
    }
}

fn timeout_secs(timeout: Duration) -> u64 {
    if timeout.is_zero() {
        0
    } else {
        timeout
            .as_secs()
            .saturating_add(u64::from(timeout.subsec_nanos() > 0))
    }
}

#[cfg(feature = "http")]
fn timeout_millis(timeout: Duration) -> u64 {
    timeout.as_millis().try_into().unwrap_or(u64::MAX)
}

#[cfg(test)]
mod dac_api_tests;

#[cfg(test)]
mod node_query_identity_tests;

#[cfg(test)]
mod on_pool_tests;

#[cfg(test)]
#[path = "request_preparation_tests.rs"]
mod request_preparation_tests;

#[cfg(test)]
mod owner_observation_tests;

#[cfg(test)]
#[path = "../tests/unit/delegated_nac.rs"]
mod delegated_nac_tests;

#[cfg(test)]
#[path = "../tests/unit/source_nac.rs"]
mod source_nac_tests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use defra_core::signing::{RemoteSigner, SigningConfig, SigningKeyType};
    use regolith::sync::Mutex;

    use super::Node;

    #[cfg(feature = "http")]
    use axum::{routing::get, Router};

    #[cfg(feature = "http")]
    use super::HttpConfig;

    pub(super) static SIGNING_STORE_GUARD: Mutex<()> = Mutex::new(());

    #[test]
    fn a_commit_task_that_ends_without_an_answer_is_indeterminate() {
        use std::time::Duration;

        use defra_core::CommitOutcome;
        use edge::EdgeError;

        for error in [
            EdgeError::Closed,
            EdgeError::Cancelled,
            EdgeError::Panicked("boom".into()),
            EdgeError::Deadline(Duration::from_secs(1)),
        ] {
            let refused = super::refused_transaction(error.clone(), "committed");
            assert_eq!(
                refused.commit_outcome(),
                Some(CommitOutcome::Indeterminate),
                "{error:?}"
            );
            assert!(!refused.is_retryable(), "{error:?}");
            assert_eq!(
                super::refused_transaction(error, "begun").commit_outcome(),
                None
            );
        }
    }

    #[cfg(feature = "http")]
    #[test]
    fn http_config_accepts_extra_routes() {
        use std::time::Duration;

        let config = HttpConfig::new(9182)
            .with_request_timeout(Duration::from_secs(120))
            .with_transaction_idle_timeout(Duration::from_secs(900))
            .with_transaction_cleanup_interval(Duration::from_secs(30))
            .with_extra_routes(Router::new().route("/healthz", get(|| async { "ok" })));

        assert_eq!(config.address.port(), 9182);
        assert_eq!(config.request_timeout, Duration::from_secs(120));
        assert_eq!(config.transaction_idle_timeout, Duration::from_secs(900));
        assert_eq!(config.transaction_cleanup_interval, Duration::from_secs(30));
        assert!(config.extra_routes.is_some());
    }

    #[cfg(feature = "http")]
    #[test]
    fn embedded_http_exposes_schema_add_and_only_read_collection_versions() {
        edge::testing::edge()
            .block_on(async {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let address = listener.local_addr().unwrap();

                let node = Node::builder()
                    .with_http(HttpConfig::with_listener(listener).unwrap())
                    .build()
                    .await
                    .unwrap();
                let client = net::http::Client::new(edge::testing::edge());
                let schema_url = format!("http://{address}/api/v0/collections");
                let created = edge::testing::edge()
                    .timeout(std::time::Duration::from_secs(5), async {
                        loop {
                            if let Ok(response) = client
                                .post(&schema_url)
                                .header(net::http::header::CONTENT_TYPE, "text/plain")
                                .body("type Book { title: String }")
                                .send()
                                .await
                            {
                                if response.status().is_success() {
                                    break response
                                        .json::<Vec<schema::CollectionVersion>>()
                                        .await
                                        .unwrap();
                                }
                            }
                            edge::testing::edge()
                                .sleep(std::time::Duration::from_millis(20))
                                .await;
                        }
                    })
                    .await
                    .expect("embedded HTTP server did not expose schema add");
                assert_eq!(created.len(), 1);
                assert_eq!(created[0].name, "Book");

                let schema = client
                    .get(format!("http://{address}/api/v0/schema"))
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .text()
                    .await
                    .unwrap();
                assert!(schema.contains("type Book"));

                let url = format!("http://{address}/api/v0/collections?get_inactive=true");
                let versions = edge::testing::edge()
                    .timeout(std::time::Duration::from_secs(5), async {
                        loop {
                            if let Ok(response) = client.get(&url).send().await {
                                if response.status().is_success() {
                                    break response
                                        .json::<Vec<schema::CollectionVersion>>()
                                        .await
                                        .unwrap();
                                }
                            }
                            edge::testing::edge()
                                .sleep(std::time::Duration::from_millis(20))
                                .await;
                        }
                    })
                    .await
                    .expect("embedded HTTP server did not expose collection versions");

                let book = versions
                    .iter()
                    .find(|version| version.name == "Book")
                    .expect("Book collection version should be returned");
                assert!(!book.collection_id.is_empty());
                assert!(!book.version_id.is_empty());

                let delete_response = client
                    .delete(format!("http://{address}/api/v0/collections/versions"))
                    .json(&vec![book.version_id.clone()])
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    delete_response.status(),
                    net::http::StatusCode::SERVICE_UNAVAILABLE,
                    "embedded collection observation must not enable destructive management"
                );

                node.shutdown().await.unwrap();
            })
            .unwrap()
    }

    #[test]
    fn timeout_secs_rounds_non_zero_duration_up() {
        assert_eq!(super::timeout_secs(std::time::Duration::ZERO), 0);
        assert_eq!(super::timeout_secs(std::time::Duration::from_millis(1)), 1);
        assert_eq!(super::timeout_secs(std::time::Duration::new(2, 1)), 3);
        assert_eq!(super::timeout_secs(std::time::Duration::from_secs(5)), 5);
    }

    #[test]
    fn node_identity_did_requires_registered_signer() {
        edge::testing::edge()
            .block_on(async {
                let _serial = SIGNING_STORE_GUARD.lock().await;
                defra_core::signing::clear_identity_store();

                let error = match Node::builder()
                    .with_node_identity_did("did:key:zMissing")
                    .build()
                    .await
                {
                    Ok(_) => panic!("unregistered node identity must fail"),
                    Err(error) => error,
                };

                assert!(
                    error
                        .to_string()
                        .contains("is not registered in the DefraDB signing registry"),
                    "{error:#}"
                );
            })
            .unwrap()
    }

    #[test]
    fn node_identity_did_accepts_registered_remote_signer() {
        edge::testing::edge()
            .block_on(async {
                let _serial = SIGNING_STORE_GUARD.lock().await;
                defra_core::signing::clear_identity_store();

                let did = "did:key:zRegisteredRemote";
                defra_core::signing::store_identity(
                    did,
                    SigningConfig {
                        key_type: SigningKeyType::Secp256r1,
                        private_key_bytes: Vec::new(),
                        public_key_bytes: vec![2, 3, 4],
                        public_key_hex: "020304".to_string(),
                        remote_signer: Some(Arc::new(TestRemoteSigner)),
                        signing_authorization: None,
                    },
                )
                .expect("the store takes the identity");

                let node = Node::builder()
                    .with_node_identity_did(did)
                    .build()
                    .await
                    .expect("registered remote signer should build");

                assert_eq!(node.node_identity_did(), Some(did));
                node.shutdown().await.unwrap();
                defra_core::signing::clear_identity_store();
            })
            .unwrap()
    }

    pub(super) struct TestRemoteSigner;

    impl RemoteSigner for TestRemoteSigner {
        fn sign_sync(
            &self,
            _data: &[u8],
            _authorization: Option<&defra_core::signing::SigningAuthorization>,
        ) -> defra_core::Result<Vec<u8>> {
            Ok(vec![1, 2, 3])
        }
    }
}

#[cfg(all(test, feature = "p2p"))]
mod p2p_bench;

#[cfg(all(test, feature = "p2p"))]
mod p2p_tests;

#[cfg(all(test, feature = "pinc-hub"))]
mod p2p_line_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../tests/unit/document_projector.rs"]
mod document_projector_tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../tests/unit/projection_access_notification.rs"]
mod projection_access_notification_tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../tests/unit/related_projection.rs"]
mod related_projection_tests;
#[cfg(test)]
#[path = "../tests/unit/userset_manager.rs"]
mod userset_manager_tests;

#[cfg(test)]
#[path = "../tests/unit/transactional_relationship.rs"]
mod transactional_relationship_tests;

#[cfg(test)]
#[path = "../tests/unit/dac_bypass_denied.rs"]
mod dac_bypass_denied_tests;
#[cfg(test)]
#[path = "../tests/unit/nac_policy_upgrade.rs"]
mod nac_policy_upgrade_tests;

#[cfg(test)]
#[path = "../tests/unit/administrative_relationship.rs"]
mod administrative_relationship_tests;
#[cfg(test)]
#[path = "../tests/unit/delegated_relationship.rs"]
mod delegated_relationship_tests;

#[cfg(all(test, feature = "vera", not(target_arch = "wasm32")))]
#[path = "../tests/unit/staged_relationship.rs"]
mod staged_relationship_tests;

#[cfg(all(test, feature = "vera", not(target_arch = "wasm32")))]
#[path = "../tests/unit/transfer_owner.rs"]
mod transfer_owner_tests;

#[cfg(all(test, feature = "vera", not(target_arch = "wasm32")))]
#[path = "../tests/unit/remote_owner_observation.rs"]
mod remote_owner_observation_tests;

#[cfg(all(test, feature = "vera", not(target_arch = "wasm32")))]
#[path = "../tests/unit/strict_access_reads.rs"]
mod strict_access_reads_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../tests/unit/verified_create.rs"]
mod verified_create_tests;

#[cfg(all(test, feature = "vera", not(target_arch = "wasm32")))]
#[path = "../tests/unit/verified_remote.rs"]
mod verified_remote_tests;

#[cfg(all(test, feature = "vera", not(target_arch = "wasm32")))]
#[path = "../tests/unit/verified_edit.rs"]
mod verified_edit_tests;

#[cfg(all(test, feature = "vera", not(target_arch = "wasm32")))]
#[path = "../tests/unit/owed_report.rs"]
mod owed_report_tests;

#[cfg(all(test, feature = "vera", not(target_arch = "wasm32")))]
#[path = "../tests/unit/vera_mode_signing.rs"]
mod vera_mode_signing_tests;

#[cfg(all(test, feature = "http"))]
mod http_signing_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod shutdown_bus_tests;

#[cfg(all(test, feature = "http", not(target_arch = "wasm32")))]
mod export_stop_tests;

#[cfg(all(test, feature = "http"))]
#[path = "../tests/unit/http_acp.rs"]
mod http_acp_tests;

#[cfg(all(test, feature = "http", feature = "vera", not(target_arch = "wasm32")))]
#[path = "../tests/unit/http_staged_relationship.rs"]
mod http_staged_relationship_tests;

#[cfg(all(test, feature = "http"))]
mod router_transform_tests;
