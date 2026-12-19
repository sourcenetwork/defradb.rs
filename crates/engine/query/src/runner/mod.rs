//! Query runner - executes queries against storage
//!
//! This module provides the QueryRunner which bridges the query planner
//! with the storage layer, executing queries and returning JSON results.
//!
//! # Transaction Support
//!
//! The QueryRunner supports executing queries within transaction contexts via
//! a `TransactionRegistry`. The registry manages transaction lifecycle and provides
//! transaction-scoped document fetchers for query execution.
//!
//! # Module Organization
//!
//! - `executor`: QueryExecutor trait implementation
//! - `fetcher`: Document fetching utilities
//! - `introspection`: GraphQL introspection handling
//! - `mutation`: Mutation execution
//! - `plan`: Plan execution utilities
//! - `query`: Main query execution logic
//! - `explain`: Explain query execution
//! - `commits`: Commits query handling

mod arrivals;
pub(crate) mod atomic;
mod chunk_access;
mod commits;
mod commits_height;
mod commits_numeric;
#[cfg(test)]
mod context_tests;
mod dac_bypass;
#[cfg(test)]
mod encrypted_select_tests;
mod executor;
mod explain;
mod export;
mod fetcher;
mod filter_index;
#[cfg(test)]
mod general_join_limits_tests;
#[cfg(feature = "introspection")]
#[path = "introspection/mod.rs"]
pub(crate) mod introspection;
#[cfg(not(feature = "introspection"))]
#[path = "introspection_disabled.rs"]
pub(crate) mod introspection;
mod json_conflicts;
#[cfg(test)]
mod json_conflicts_tests;
mod mutation;
mod mutation_inputs;
mod nac_scope;
mod owner_confirmation;
mod owners;
mod pinned;
mod plan;
mod plan_aggregates;
mod plan_drive;
mod plan_formatting;
mod plan_validation;
mod prepare;
mod prepare_fetcher;
#[cfg(test)]
mod prepare_parse_tests;
mod query;
mod remembered;
mod remote_authority;
mod scoped_fetcher;
#[cfg(test)]
#[path = "scoped_fetcher_install_tests.rs"]
mod scoped_fetcher_install_tests;
mod se_transport;
#[cfg(test)]
mod similarity_validation_tests;
mod strict_access;
mod turn;
#[cfg(all(test, feature = "introspection"))]
mod txn_schema_reuse_tests;
#[cfg(test)]
mod variable_check_provider_tests;
mod version;

pub use executor::within_deadline;
pub use se_transport::SeQueryTransport;

use acp::{DocumentACP, Identity as AcpIdentity};
use async_trait::async_trait;
use defra_core::RequestContext;
use identity::Did;
use rapidhash::{HashMapExt, RapidHashMap};
use schema::CollectionVersion;
use serde_json::Value as JsonValue;
use std::sync::Arc;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::fetcher::{CollectionProvider, StaticCollectionProvider};
use crate::limits::QueryLimits;
use crate::mutator::CollectionTruncator;
use crate::mutator::DocMutator;
use crate::planner::Doc;
use crate::txn::{AcpRegistrationProjection, NoOpTransactionRegistry, TransactionRegistry};

// Re-export for backwards compatibility
pub use crate::fetcher::{DocFetcher, FetchByIdsResult, IndexScanResult};

struct NoOpDocumentAcp;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentACP for NoOpDocumentAcp {
    async fn register_doc_object(
        &self,
        _identity: &Did,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        Ok(())
    }

    async fn is_doc_registered(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn check_doc_access(
        &self,
        _identity: &AcpIdentity,
        _permission: acp::DocumentPermission,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<bool> {
        Ok(true)
    }

    async fn add_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy_id: &str,
        _collection_id: &str,
        _doc_id: &str,
        _relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn delete_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy_id: &str,
        _collection_id: &str,
        _doc_id: &str,
        _relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn unregister_doc_object(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<()> {
        Ok(())
    }
}

/// Query runner that executes GraphQL queries against storage.
pub struct QueryRunner<F, R = NoOpTransactionRegistry>
where
    F: DocFetcher,
    R: TransactionRegistry,
{
    /// Document fetcher for storage access (used for non-transactional queries)
    pub(crate) fetcher: Arc<F>,
    /// Collection provider for on-demand schema resolution
    pub(crate) collection_provider: Arc<dyn CollectionProvider>,
    /// Transaction registry for transaction lifecycle management
    pub(crate) registry: Arc<R>,
    /// Document mutator for mutation operations (optional)
    pub(crate) mutator: Option<Arc<dyn DocMutator>>,
    /// Collection truncator for local hard-delete mutations (optional).
    pub(crate) collection_truncator: Option<Arc<dyn CollectionTruncator>>,
    /// Document ACP for permission checks.
    ///
    /// Defaults to a no-op ACP implementation that allows access and treats
    /// documents as unregistered, matching the "ACP not configured" behavior.
    pub(crate) acp: Arc<dyn DocumentACP>,
    /// Explicit transaction/request projection for external ACP registrations.
    pub(crate) acp_registration_projection: Option<Arc<AcpRegistrationProjection>>,
    /// Optional lens transform store for view queries with transforms
    pub(crate) lens_store: Option<Arc<dyn lens::TransformStore>>,
    /// Query execution timeout in seconds (0 = no timeout). Default: 30.
    pub(crate) query_timeout: u64,
    /// Pool that owns this runner's off-worker deadline timers.
    pub(crate) deadline_pool: Option<workers::Pool>,
    /// Query parsing and filter evaluation guardrails.
    pub(crate) query_limits: QueryLimits,
    /// Optional searchable-encryption remote query transport.
    ///
    /// When set, `encrypted_<Collection>` queries fan search tags out to
    /// replicators (Go semantics). `None` means searchable encryption is off,
    /// so `encrypted_<Collection>` does not exist, as in Go.
    pub(crate) se_transport: Option<Arc<dyn SeQueryTransport>>,
    /// App read validator, checked after ACP on every read path.
    pub(crate) retry_inputs: Option<crate::prepared::PreparedInputMemo>,
    pub(crate) read_validator: Option<Arc<dyn crate::access_hooks::ReadValidator>>,
    /// App write validator, checked before ACP on every mutation.
    pub(crate) write_validator: Option<Arc<dyn crate::access_hooks::WriteValidator>>,
    /// Cache of built introspection schemas, shared by the runners bound to
    /// requests from this one.
    pub(crate) introspection_cache: Arc<introspection::cache::IntrospectionSchemaCache>,
    /// Parent cuts keyed by text digest and splitter settings.
    pub(crate) chunk_cuts: Arc<crate::plan::ChunkCutCache>,
    /// The `@chunk` cutters this node cuts with.
    pub(crate) cutters: chunk_split::split::Cutters,
    /// The collections the request's access walk decided, when a backstop
    /// must refuse a read of any other collection
    /// ([`scoped_fetcher::ScopedFetcher`]). Set only when node access control
    /// is on, the walk decided a collection, and the caller holds no
    /// node-wide `get-collection`.
    pub(crate) backstop: Option<Arc<scoped_fetcher::DecidedCollections>>,
    /// A test's replacement for the set a walk's decided set installs, so a
    /// runner-level test can tell the backstop's refusal from the walk's and
    /// fail when an install point goes missing.
    #[cfg(test)]
    pub(crate) backstop_doctor: Option<Arc<BackstopDoctor>>,
    /// Optional embedded `sagax` vectorized/JIT query runtime.
    pub(crate) sagax: Option<Arc<crate::sagax_bridge::SagaxRuntime>>,
    /// Whether this runner executes inside an explicit transaction rather than
    /// a standalone autocommit read.
    pub(crate) in_explicit_txn: bool,
    /// When running inside a writable transaction, the committed collection
    /// provider used to verify that a collection schema is committed before
    /// touching the global `sagax` runtime.
    pub(crate) committed_collection_provider: Option<Arc<dyn CollectionProvider>>,
    #[cfg(feature = "testing")]
    plan_ready: Option<Arc<PlanReady>>,
    /// The context of the request this runner serves; `None` for a runner
    /// bound to none (see [`QueryRunner::for_request`]), which reads
    /// [`RequestContext::ambient`] at each use.
    context: Option<RequestContext>,
}

#[cfg(feature = "testing")]
type PlanReady = dyn Fn() -> futures::future::BoxFuture<'static, ()> + Send + Sync;

#[cfg(test)]
type BackstopDoctor = dyn Fn(
        Option<Arc<scoped_fetcher::DecidedCollections>>,
    ) -> Option<Arc<scoped_fetcher::DecidedCollections>>
    + Send
    + Sync;

impl<F, R> Clone for QueryRunner<F, R>
where
    F: DocFetcher,
    R: TransactionRegistry,
{
    fn clone(&self) -> Self {
        Self {
            fetcher: self.fetcher.clone(),
            collection_provider: self.collection_provider.clone(),
            registry: self.registry.clone(),
            mutator: self.mutator.clone(),
            collection_truncator: self.collection_truncator.clone(),
            acp: self.acp.clone(),
            acp_registration_projection: self.acp_registration_projection.clone(),
            lens_store: self.lens_store.clone(),
            query_timeout: self.query_timeout,
            deadline_pool: self.deadline_pool.clone(),
            query_limits: self.query_limits,
            se_transport: self.se_transport.clone(),
            retry_inputs: self.retry_inputs.clone(),
            read_validator: self.read_validator.clone(),
            write_validator: self.write_validator.clone(),
            introspection_cache: self.introspection_cache.clone(),
            chunk_cuts: self.chunk_cuts.clone(),
            cutters: self.cutters.clone(),
            backstop: self.backstop.clone(),
            #[cfg(test)]
            backstop_doctor: self.backstop_doctor.clone(),
            sagax: self.sagax.clone(),
            in_explicit_txn: self.in_explicit_txn,
            committed_collection_provider: self.committed_collection_provider.clone(),
            context: self.context.clone(),
            #[cfg(feature = "testing")]
            plan_ready: self.plan_ready.clone(),
        }
    }
}

impl<F> QueryRunner<F, NoOpTransactionRegistry>
where
    F: DocFetcher + 'static,
{
    /// Create a new query runner with the given fetcher and collections.
    ///
    /// This creates a runner without transaction support. Use `with_registry`
    /// to enable transaction support.
    pub fn new(fetcher: F, collections: Vec<CollectionVersion>) -> Self {
        Self {
            fetcher: Arc::new(fetcher),
            collection_provider: Arc::new(StaticCollectionProvider::new(collections)),
            registry: Arc::new(NoOpTransactionRegistry),
            mutator: None,
            collection_truncator: None,
            acp: Arc::new(NoOpDocumentAcp),
            acp_registration_projection: None,
            lens_store: None,
            query_timeout: 30,
            deadline_pool: None,
            query_limits: QueryLimits::default(),
            read_validator: None,
            write_validator: None,
            retry_inputs: None,
            #[cfg(feature = "testing")]
            plan_ready: None,
            se_transport: None,
            introspection_cache: Default::default(),
            chunk_cuts: Default::default(),
            cutters: Default::default(),
            backstop: None,
            #[cfg(test)]
            backstop_doctor: None,
            sagax: None,
            in_explicit_txn: false,
            committed_collection_provider: None,
            context: None,
        }
    }

    /// Create a new query runner with a collection provider.
    ///
    /// This creates a runner without transaction support. The provider is used
    /// to resolve collections on-demand, enabling dynamic schema updates.
    pub fn with_provider(fetcher: F, provider: Arc<dyn CollectionProvider>) -> Self {
        Self {
            fetcher: Arc::new(fetcher),
            collection_provider: provider,
            registry: Arc::new(NoOpTransactionRegistry),
            mutator: None,
            collection_truncator: None,
            acp: Arc::new(NoOpDocumentAcp),
            acp_registration_projection: None,
            lens_store: None,
            query_timeout: 30,
            deadline_pool: None,
            query_limits: QueryLimits::default(),
            read_validator: None,
            write_validator: None,
            retry_inputs: None,
            #[cfg(feature = "testing")]
            plan_ready: None,
            se_transport: None,
            introspection_cache: Default::default(),
            chunk_cuts: Default::default(),
            cutters: Default::default(),
            backstop: None,
            #[cfg(test)]
            backstop_doctor: None,
            sagax: None,
            in_explicit_txn: false,
            committed_collection_provider: None,
            context: None,
        }
    }
}

impl<F, R> QueryRunner<F, R>
where
    F: DocFetcher + 'static,
    R: TransactionRegistry,
{
    /// Create a new query runner with transaction support.
    ///
    /// This uses a static collection provider for backward compatibility.
    /// For dynamic schema updates, use `with_registry_and_provider`.
    pub fn with_registry(fetcher: F, collections: Vec<CollectionVersion>, registry: R) -> Self {
        Self {
            fetcher: Arc::new(fetcher),
            collection_provider: Arc::new(StaticCollectionProvider::new(collections)),
            registry: Arc::new(registry),
            mutator: None,
            collection_truncator: None,
            acp: Arc::new(NoOpDocumentAcp),
            acp_registration_projection: None,
            lens_store: None,
            query_timeout: 30,
            deadline_pool: None,
            query_limits: QueryLimits::default(),
            read_validator: None,
            write_validator: None,
            retry_inputs: None,
            #[cfg(feature = "testing")]
            plan_ready: None,
            se_transport: None,
            introspection_cache: Default::default(),
            chunk_cuts: Default::default(),
            cutters: Default::default(),
            backstop: None,
            #[cfg(test)]
            backstop_doctor: None,
            sagax: None,
            in_explicit_txn: false,
            committed_collection_provider: None,
            context: None,
        }
    }

    /// Create a new query runner with transaction support and a collection provider.
    ///
    /// This is the recommended constructor for production use. The provider resolves
    /// collections on-demand from the database, ensuring newly added schemas are
    /// immediately available for queries.
    pub fn with_registry_and_provider(
        fetcher: F,
        provider: Arc<dyn CollectionProvider>,
        registry: R,
    ) -> Self {
        Self {
            fetcher: Arc::new(fetcher),
            collection_provider: provider,
            registry: Arc::new(registry),
            mutator: None,
            collection_truncator: None,
            acp: Arc::new(NoOpDocumentAcp),
            acp_registration_projection: None,
            lens_store: None,
            query_timeout: 30,
            deadline_pool: None,
            query_limits: QueryLimits::default(),
            read_validator: None,
            retry_inputs: None,
            #[cfg(feature = "testing")]
            plan_ready: None,
            write_validator: None,
            se_transport: None,
            introspection_cache: Default::default(),
            chunk_cuts: Default::default(),
            cutters: Default::default(),
            backstop: None,
            #[cfg(test)]
            backstop_doctor: None,
            sagax: None,
            in_explicit_txn: false,
            committed_collection_provider: None,
            context: None,
        }
    }

    /// Create a new query runner with a shared transaction registry.
    ///
    /// Use this when you need to share the registry with other components
    /// (e.g., for transaction-aware migration configuration).
    pub fn with_arc_registry_and_provider(
        fetcher: F,
        provider: Arc<dyn CollectionProvider>,
        registry: Arc<R>,
    ) -> Self {
        Self {
            fetcher: Arc::new(fetcher),
            collection_provider: provider,
            registry,
            mutator: None,
            collection_truncator: None,
            acp: Arc::new(NoOpDocumentAcp),
            acp_registration_projection: None,
            lens_store: None,
            query_timeout: 30,
            deadline_pool: None,
            query_limits: QueryLimits::default(),
            read_validator: None,
            retry_inputs: None,
            #[cfg(feature = "testing")]
            plan_ready: None,
            write_validator: None,
            se_transport: None,
            introspection_cache: Default::default(),
            chunk_cuts: Default::default(),
            cutters: Default::default(),
            backstop: None,
            #[cfg(test)]
            backstop_doctor: None,
            sagax: None,
            in_explicit_txn: false,
            committed_collection_provider: None,
            context: None,
        }
    }

    /// Set the document mutator for mutation operations.
    ///
    /// This enables support for CREATE, UPDATE, and DELETE mutations.
    pub fn with_mutator(mut self, mutator: Arc<dyn DocMutator>) -> Self {
        self.mutator = Some(mutator);
        self
    }

    /// Set the collection truncator for `truncate_<Collection>` mutations.
    pub fn with_collection_truncator(mut self, truncator: Arc<dyn CollectionTruncator>) -> Self {
        self.collection_truncator = Some(truncator);
        self
    }

    /// Set the document ACP for permission checks.
    ///
    /// When set, queries will filter results based on the identity's permissions.
    /// Collections with a policy will have ACP enforced; others are unaffected.
    pub(crate) fn scoped_runner(&self, acp: Arc<dyn DocumentACP>) -> Self {
        Self {
            acp: acp::bound_to_request(&acp, &self.context()),
            ..self.clone()
        }
    }

    /// This runner serving one request: everything it runs reads `context`
    /// for that request's own state, and its ACP acts with the credentials
    /// the request carries.
    pub fn for_request(&self, context: RequestContext) -> Self {
        Self {
            acp: acp::bound_to_request(&self.acp, &context),
            context: Some(context),
            ..self.clone()
        }
    }

    /// This runner serving `request`, in its context; a request built
    /// without one runs in [`RequestContext::ambient`].
    pub(crate) fn for_query(&self, request: &crate::executor::QueryRequest) -> Self {
        self.for_request(request.context.clone().or_ambient())
    }

    /// The context of the request this runner serves.
    pub(crate) fn context(&self) -> std::borrow::Cow<'_, RequestContext> {
        RequestContext::bound_or_ambient(self.context.as_ref())
    }

    /// This runner serving a request `caller` makes: the creator of what it
    /// writes and, when there is one, the identity acting in it. Without a
    /// caller, the identity its boundary established acts.
    pub(crate) fn for_caller(&self, caller: Option<&Did>) -> Self {
        self.for_request(
            self.context()
                .into_owned()
                .with_identity(self.acting_identity(caller))
                .with_creator(caller.map(ToString::to_string)),
        )
    }

    /// The identity acting in a request `caller` makes: the caller, or the
    /// identity its boundary established when there is no caller.
    pub(crate) fn acting_identity(&self, caller: Option<&Did>) -> Option<String> {
        caller
            .map(ToString::to_string)
            .or_else(|| self.context().identity().map(str::to_owned))
    }

    /// This runner resolving collections through `provider`.
    pub(crate) fn with_collection_provider(&self, provider: Arc<dyn CollectionProvider>) -> Self {
        let mut runner = self.scoped_runner(self.acp.clone());
        runner.collection_provider = provider;
        runner
    }

    pub fn with_acp(mut self, acp: Arc<dyn DocumentACP>) -> Self {
        if let Some(mutator) = &self.mutator {
            mutator.set_document_acp(acp.clone());
        }
        self.acp = acp;
        self
    }

    /// Cuts chunks with the `@chunk` cutters of this node, `cutters`. A runner
    /// given other cutters starts with a fresh cut cache, so a cut cached under
    /// the cutters it no longer has is never read back.
    pub fn with_cutters(mut self, cutters: chunk_split::split::Cutters) -> Self {
        if !self.cutters.same_as(&cutters) {
            self.chunk_cuts = Default::default();
        }
        self.cutters = cutters;
        self
    }

    /// Hits and misses of the chunk cut cache this runner shares with the runners bound from it.
    pub fn chunk_cut_stats(&self) -> crate::plan::ChunkCutStats {
        self.chunk_cuts.stats()
    }

    /// Pause a test query after planning and before its plan opens a scan.
    #[cfg(feature = "testing")]
    pub fn with_plan_ready(mut self, ready: Arc<PlanReady>) -> Self {
        self.plan_ready = Some(ready);
        self
    }

    pub(crate) async fn init_query_plan(
        &self,
        plan: &mut dyn crate::planner::PlanNode,
    ) -> Result<()> {
        #[cfg(feature = "testing")]
        if let Some(ready) = &self.plan_ready {
            ready().await;
        }
        plan.init().await
    }

    /// Gate what clients read with an app validator. It narrows ACP and
    /// never widens it.
    pub fn with_read_validator(
        mut self,
        validator: Arc<dyn crate::access_hooks::ReadValidator>,
    ) -> Self {
        self.read_validator = Some(validator);
        self
    }

    /// Refuse client mutations with an app validator before any block is built.
    pub fn with_write_validator(
        mut self,
        validator: Arc<dyn crate::access_hooks::WriteValidator>,
    ) -> Self {
        self.write_validator = Some(validator);
        self
    }

    /// Whether the app read validator, if any governs `collection`, lets this
    /// identity read `doc_id`.
    pub(crate) async fn app_may_read(
        &self,
        identity: Option<&Did>,
        collection: &CollectionVersion,
        doc_id: &str,
    ) -> Result<bool> {
        crate::access_hooks::read::app_allows(
            self.app_read_check(identity.cloned(), collection).as_ref(),
            doc_id,
        )
        .await
    }

    pub(crate) async fn resolve_read_validation_input(
        &self,
        input: &crate::prepared::PreparedInputRequest,
    ) -> Result<Arc<[u8]>> {
        let input: crate::access_hooks::read::ReadValidationInput =
            serde_json::from_slice(input.exact_request())
                .map_err(|error| QueryError::execution(error.to_string()))?;
        let identity = input
            .identity
            .as_deref()
            .map(Did::new)
            .transpose()
            .map_err(|error| QueryError::execution(error.to_string()))?;
        let check = crate::access_hooks::AppReadCheck::bind(
            self.read_validator.as_ref(),
            identity,
            &input.collection,
        );
        let allowed = crate::access_hooks::read::app_allows(check.as_ref(), &input.doc_id).await?;
        Ok(serde_json::to_vec(&allowed)
            .map_err(|error| QueryError::execution(error.to_string()))?
            .into())
    }

    /// Doc IDs the app read validator lets this identity read.
    pub(crate) async fn app_readable_ids(
        &self,
        identity: Option<&Did>,
        collection: &CollectionVersion,
        doc_ids: Vec<String>,
    ) -> Result<Vec<String>> {
        let mut readable = Vec::with_capacity(doc_ids.len());
        for doc_id in doc_ids {
            if self.app_may_read(identity, collection, &doc_id).await? {
                readable.push(doc_id);
            }
        }
        Ok(readable)
    }

    /// What hides `collection`'s documents from `identity`: the same
    /// decision a plan's permission filter makes for a row of it, for the
    /// reads that happen outside a plan. `None` when nothing hides any.
    pub(crate) fn read_gate(
        &self,
        identity: Option<&Did>,
        collection: &CollectionVersion,
    ) -> Option<crate::plan::ReadGate> {
        crate::plan::ReadGate::new(
            crate::plan::AcpRead::bind(
                &self.acp,
                identity.cloned(),
                self.context().dac_bypass(),
                self.context().strict_access_reads(),
                collection,
            ),
            self.app_read_check(identity.cloned(), collection),
            self.acp_registration_projection.clone(),
            self.retry_inputs.clone(),
        )
    }

    pub(crate) fn app_read_check(
        &self,
        identity: Option<Did>,
        collection: &CollectionVersion,
    ) -> Option<crate::access_hooks::AppReadCheck> {
        crate::access_hooks::AppReadCheck::bind(self.read_validator.as_ref(), identity, collection)
            .map(|check| check.with_retry_inputs(self.retry_inputs.clone()))
    }

    /// Set the searchable-encryption remote query transport.
    ///
    /// When set, `encrypted_<Collection>` queries resolve by fanning search tags
    /// out to replicators (Go's owner-queries-replicator model). Without it,
    /// `encrypted_<Collection>` fails validation as it does in Go.
    pub fn with_se_transport(mut self, transport: Arc<dyn SeQueryTransport>) -> Self {
        self.se_transport = Some(transport);
        self
    }

    /// Set the lens transform store for view queries with transforms.
    pub fn with_lens_store(mut self, store: Arc<dyn lens::TransformStore>) -> Self {
        self.lens_store = Some(store);
        self
    }

    /// Set the limit on preparing a request, and on each attempt at running
    /// it, in seconds (0 = no limit).
    pub fn with_query_timeout(mut self, timeout_secs: u64) -> Self {
        self.query_timeout = timeout_secs;
        self
    }

    /// This runner with the walk's decided set installed: every read it makes
    /// through [`Self::read_fetcher`] is refused outside the set.
    pub(crate) fn with_backstop(
        mut self,
        decided: Arc<scoped_fetcher::DecidedCollections>,
    ) -> Self {
        self.backstop = Some(decided);
        self
    }

    /// Replace the set each path installs for the walk's decided set, for a
    /// test that must tell the backstop's refusal from the walk's.
    #[cfg(test)]
    pub(crate) fn with_backstop_doctor(mut self, doctor: Arc<BackstopDoctor>) -> Self {
        self.backstop_doctor = Some(doctor);
        self
    }

    /// The set `walked` installs under this request's reads, if any: the
    /// walk's own, unless a test doctor's it.
    pub(crate) fn installable_backstop(
        &self,
        walked: &nac_scope::WalkedTargets,
    ) -> Option<Arc<scoped_fetcher::DecidedCollections>> {
        #[cfg(test)]
        if let Some(doctor) = &self.backstop_doctor {
            return doctor(walked.backstop());
        }
        walked.backstop()
    }

    /// The fetcher this request's reads go through: this runner's own, or the
    /// same one behind the walk's backstop when the request has a decided set
    /// (see [`scoped_fetcher`]). With no backstop it is a plain share of the
    /// runner's fetcher.
    pub(crate) fn read_fetcher(&self) -> Arc<dyn DocFetcher> {
        let inner: Arc<dyn DocFetcher> = self.fetcher.clone();
        self.guard(inner)
    }

    /// `inner` under this request's backstop, when it has one. A path reading
    /// through a transaction's or a batch's own fetcher wraps that fetcher
    /// here, so the guard sees the transaction's reads.
    pub(crate) fn guard(&self, inner: Arc<dyn DocFetcher>) -> Arc<dyn DocFetcher> {
        scoped_fetcher::guarded(self.backstop.as_ref(), inner)
    }

    /// Set the pool that owns off-worker deadline timers for this runner.
    /// Standalone runners without an owning pool use the process default.
    pub fn with_deadline_pool(mut self, pool: Option<workers::Pool>) -> Self {
        self.deadline_pool = pool;
        self
    }

    /// Set query parsing and filter evaluation limits.
    pub fn with_query_limits(mut self, limits: QueryLimits) -> Self {
        self.query_limits = limits;
        self
    }

    /// Attach a shared embedded `sagax` vectorized/JIT query runtime.
    pub fn with_sagax(mut self, runtime: Arc<crate::sagax_bridge::SagaxRuntime>) -> Self {
        self.sagax = Some(runtime);
        self
    }

    /// Enable the embedded `sagax` query engine with default configuration.
    pub fn with_default_sagax(self) -> Result<Self> {
        let runtime =
            crate::sagax_bridge::SagaxRuntime::new(crate::sagax_bridge::SagaxConfig::default())?;
        Ok(self.with_sagax(Arc::new(runtime)))
    }

    /// Return the attached `sagax` runtime, if configured.
    pub fn sagax_runtime(&self) -> Option<&Arc<crate::sagax_bridge::SagaxRuntime>> {
        self.sagax.as_ref()
    }

    /// Enable or disable the introspection schema cache.
    pub fn with_introspection_cache(mut self, enabled: bool) -> Self {
        self.introspection_cache =
            Arc::new(introspection::cache::IntrospectionSchemaCache::new(enabled));
        self
    }

    #[cfg(test)]
    #[cfg_attr(not(feature = "introspection"), allow(dead_code))]
    pub(crate) fn introspection_build_count(&self) -> u64 {
        self.introspection_cache.build_count()
    }

    /// The provider this runner resolves collections through: a transaction's
    /// own provider for a runner scoped to that transaction, so its uncommitted
    /// schemas are visible, and the process-wide one otherwise. When the
    /// request names a collection version, that version answers for its
    /// collection's name. The provider is not `Sync` in the single-threaded
    /// browser build, where nothing shares it across threads.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn effective_provider(&self) -> Arc<dyn CollectionProvider> {
        match self.context().collection_version() {
            Some(version_id) => Arc::new(pinned::PinnedProvider::new(
                self.collection_provider.clone(),
                version_id.to_owned(),
            )),
            None => self.collection_provider.clone(),
        }
    }

    pub(crate) fn transaction_collection_provider(
        &self,
        handle: &crate::txn::TransactionHandle,
    ) -> Result<Arc<dyn CollectionProvider>> {
        Ok(Arc::new(crate::txn::TxnCollections::new(
            Arc::clone(&self.registry),
            self.context().into_owned(),
            handle.clone(),
            Arc::clone(&self.collection_provider),
        )))
    }

    /// Get the names of all collections.
    ///
    /// Returns a sorted list of collection names registered with this runner.
    pub async fn collection_names(&self) -> Result<Vec<String>> {
        let mut names = self.effective_provider().list_collections().await?;
        names.sort();
        Ok(names)
    }

    /// Check if a collection exists.
    pub async fn has_collection(&self, name: &str) -> Result<bool> {
        Ok(self
            .effective_provider()
            .get_collection(name)
            .await?
            .is_some())
    }

    /// Resolve a collection on-demand from the provider.
    ///
    /// Returns the collection schema or an error if not found.
    pub(crate) async fn get_collection(&self, name: &str) -> Result<Arc<CollectionVersion>> {
        self.effective_provider()
            .get_collection(name)
            .await?
            .ok_or_else(|| QueryError::collection_not_found(name))
    }

    /// Get all collections as a RapidHashMap for operations that need multiple collections.
    ///
    /// This is used internally for plan building which requires access to multiple
    /// collection schemas simultaneously (e.g., for joins).
    pub(crate) async fn collections_map(
        &self,
    ) -> Result<RapidHashMap<String, Arc<CollectionVersion>>> {
        let provider = self.effective_provider();
        let names = provider.list_collections().await?;
        let mut map = RapidHashMap::new();
        for name in names {
            if let Some(coll) = provider.get_collection(&name).await? {
                map.insert(name, coll);
            }
        }
        Ok(map)
    }

    /// Convert a plan Doc to JSON for output.
    pub(crate) fn doc_to_json(&self, doc: &Doc, mapping: &DocumentMapping) -> Result<JsonValue> {
        plan::doc_to_json(doc, mapping)
    }

    /// Execute an introspection query (__schema, __type).
    ///
    /// Introspection queries are executed against a dynamically generated GraphQL
    /// schema based on the current collections, rather than against document storage.
    #[cfg(feature = "introspection")]
    pub(crate) async fn execute_introspection(
        &self,
        query: &str,
        variables: Option<&RapidHashMap<String, JsonValue>>,
        operation_name: Option<&str>,
    ) -> Result<JsonValue> {
        let schema = self.request_schema().await?;
        introspection::execute_against(&schema, query, variables, operation_name).await
    }

    #[cfg(not(feature = "introspection"))]
    pub(crate) async fn execute_introspection(
        &self,
        query: &str,
        variables: Option<&RapidHashMap<String, JsonValue>>,
        operation_name: Option<&str>,
    ) -> Result<JsonValue> {
        let document = crate::query_parse::parse_document(query)?;
        let mut collections = Vec::new();
        if introspection::needs_collections(&document) {
            let provider = self.effective_provider();
            for name in provider.list_collections().await? {
                if let Some(collection) = provider.get_collection(&name).await? {
                    collections.push(collection);
                }
            }
        }
        introspection::execute(
            &document,
            variables,
            operation_name,
            &collections,
            self.query_limits,
        )
    }

    #[cfg(feature = "introspection")]
    async fn request_schema(&self) -> Result<async_graphql::dynamic::Schema> {
        let provider = self.effective_provider();
        let cache = &self.introspection_cache;

        // Fast path: the provider proves its view unchanged since a cached
        // build, so nothing needs materializing at all.
        let epoch = if cache.enabled() {
            provider.schema_epoch()
        } else {
            None
        };
        if let Some(schema) = epoch.and_then(|epoch| cache.head_get(epoch)) {
            return Ok(schema);
        }

        // Without an epoch, a stamp the provider reads before listing serves
        // the view's build with nothing materialized; failing that, the
        // collections this view materializes are the key: sorted, so one view
        // listed in another order is still one key.
        let by_view = cache.enabled() && epoch.is_none();
        let stamp = by_view.then(|| provider.view_stamp()).flatten();
        if let Some(schema) = stamp.and_then(|stamp| cache.view_stamped(stamp)) {
            return Ok(schema);
        }
        let mut names = provider.list_collections().await?;
        if by_view {
            names.sort_unstable();
        }
        let mut collections = Vec::with_capacity(names.len());
        for name in names {
            if let Some(coll) = provider.get_collection(&name).await? {
                collections.push(coll);
            }
        }
        if by_view {
            if let Some(schema) = cache.view_get(&collections) {
                self.keep_view(&provider, stamp, collections, &schema);
                return Ok(schema);
            }
        }

        let build_start = web_time::Instant::now();
        let schema = introspection::build_introspection_schema(&collections)
            .map_err(|e| QueryError::introspection(format!("failed to build schema: {}", e)))?;
        cache.note_build();
        tracing::debug!(
            collections = collections.len(),
            elapsed_ms = build_start.elapsed().as_millis() as u64,
            "built introspection schema"
        );

        if by_view {
            self.keep_view(&provider, stamp, collections, &schema);
        } else {
            self.promote_head(&provider, epoch, &schema);
        }
        Ok(schema)
    }

    pub(super) async fn checked_operation(
        &self,
        request: &crate::executor::QueryRequest,
        variables: Option<&RapidHashMap<String, JsonValue>>,
    ) -> Result<crate::query_parse::ParsedOperation> {
        if request.parsed.is_some() || !request.query.contains('$') {
            return request.operation(variables, self.query_limits);
        }
        let document = crate::query_parse::parse_document(&request.query)?;
        use graphql_parser::query::{Definition, OperationDefinition};
        if document
            .definitions
            .iter()
            .any(|definition| match definition {
                Definition::Operation(OperationDefinition::Query(operation)) => {
                    !operation.variable_definitions.is_empty()
                }
                Definition::Operation(OperationDefinition::Mutation(operation)) => {
                    !operation.variable_definitions.is_empty()
                }
                Definition::Operation(OperationDefinition::Subscription(operation)) => {
                    !operation.variable_definitions.is_empty()
                }
                _ => false,
            })
        {
            #[cfg(feature = "introspection")]
            {
                let schema = self.request_schema().await?;
                crate::query_parse::variable_positions::check(&document, schema.registry())?;
            }
            #[cfg(not(feature = "introspection"))]
            {
                let provider = self.effective_provider();
                let mut collections = Vec::new();
                for name in provider.list_collections().await? {
                    if let Some(collection) = provider.get_collection(&name).await? {
                        collections.push(collection);
                    }
                }
                crate::query_parse::variable_positions_disabled::check(&document, &collections)?;
            }
        }
        crate::query_parse::parse_request_document(
            document,
            &request.query,
            variables,
            request.operation_name.as_deref(),
            self.query_limits,
        )
    }

    /// Keeps `schema`, built from `collections`, under `stamp`, the stamp read
    /// before they were listed, iff the provider's stamp still equals it: no
    /// change landed while they were materialized, so they are that view's.
    /// Otherwise it is kept under no stamp, and the next statement lists
    /// again.
    #[cfg(feature = "introspection")]
    fn keep_view(
        &self,
        provider: &Arc<dyn CollectionProvider>,
        stamp: Option<crate::collection_provider::ViewStamp>,
        collections: Vec<Arc<CollectionVersion>>,
        schema: &async_graphql::dynamic::Schema,
    ) {
        let current = stamp.filter(|stamp| provider.view_stamp() == Some(*stamp));
        self.introspection_cache
            .view_put(current, collections, schema.clone());
    }

    /// Install `schema` in the head slot iff the provider's epoch still equals
    /// the one read before materializing — proof the view was not torn or
    /// superseded by a concurrent schema change. A failed check only skips
    /// caching; the schema itself is still served, matching the atomicity of
    /// the uncached path.
    #[cfg(feature = "introspection")]
    fn promote_head(
        &self,
        provider: &Arc<dyn CollectionProvider>,
        epoch: Option<crate::collection_provider::SchemaEpoch>,
        schema: &async_graphql::dynamic::Schema,
    ) {
        if let Some(epoch) = epoch {
            if provider.schema_epoch() == Some(epoch) {
                self.introspection_cache.head_put(epoch, schema.clone());
            }
        }
    }
}

#[cfg(test)]
mod browser_validation_tests;
#[cfg(test)]
mod owners_tests;

#[cfg(all(test, not(feature = "introspection")))]
mod browser_introspection_tests {
    use super::*;
    use crate::executor::{QueryExecutor, QueryRequest};
    use crate::test_utils::MockFetcher;
    use crate::StaticCollectionProvider;

    #[test]
    #[mantra_macros::req_test("defra.wasm.schema_introspection")]
    fn the_browser_build_keeps_root_typename_and_omits_schema_introspection() {
        workers::block_on(async {
            let user = CollectionVersion::new(
                "User",
                "user",
                "user",
                vec![
                    schema::FieldDescription::new(
                        "1",
                        "name",
                        schema::FieldKind::string(),
                        schema::CType::LwwRegister,
                    ),
                    schema::FieldDescription::new(
                        "2",
                        "age",
                        schema::FieldKind::int(),
                        schema::CType::LwwRegister,
                    ),
                ],
            );
            let runner = QueryRunner::with_provider(
                MockFetcher::new(),
                Arc::new(StaticCollectionProvider::new(vec![user])),
            );

            let ok = |query: &str| {
                let request = QueryRequest::new(query);
                async { data(runner.execute(request).await) }
            };
            assert_eq!(ok("{ __typename }").await, serde_json::json!({ "__typename": "Query" }));
            assert_eq!(
                ok("query { __typename ...RootFields } fragment RootFields on Query { root: __typename }").await,
                serde_json::json!({ "__typename": "Query", "root": "Query" })
            );
            assert_eq!(
                ok("query($skip: Boolean! = true) { skipped: __typename @skip(if: $skip), shown: __typename }").await,
                serde_json::json!({ "shown": "Query" })
            );
            assert_eq!(
                data(
                    runner
                        .execute(
                            QueryRequest::new(
                                "query($skip: Boolean!) { skipped: __typename @skip(if: $skip), shown: __typename }"
                            )
                            .with_variables(serde_json::json!({ "skip": true })),
                        )
                        .await,
                ),
                serde_json::json!({ "shown": "Query" })
            );
            assert_eq!(
                data(
                    runner
                        .execute(
                            QueryRequest::new("query A { __typename } query B { __typename }")
                                .with_operation_name("B"),
                        )
                        .await,
                ),
                serde_json::json!({ "__typename": "Query" })
            );

            for query in [
                "query($ids: [ID!] = []) { User { _version { heads(cid: $ids) { cid } } } }",
                "query($ids: [ID!] = []) { User { _version { links(docID: $ids) { cid } } } }",
            ] {
                assert_eq!(ok(query).await, serde_json::json!({"User": []}));
            }

            // Check the position separately: the shared planner still rejects COUNT(_version).
            let count = graphql_parser::parse_query::<String>(
                "query($n: Int = 1) { User { COUNT(_version: {limit: $n, offset: $n}) } }",
            ).unwrap();
            let user = runner.collection_provider.get_collection("User").await.unwrap().unwrap();
            crate::query_parse::variable_positions_disabled::check(
                &count, &[user],
            ).unwrap();

            for (query, expected) in [
                (
                    "query A { __typename } query B { __typename }",
                    "operation name",
                ),
                (
                    "{ __schema { queryType { name } } }",
                    "introspection error: GraphQL schema introspection is not available in the browser build",
                ),
                (
                    "{ __type(name: \"User\") { name } }",
                    "introspection error: GraphQL schema introspection is not available in the browser build",
                ),
                (
                    "{ __typename ...F } fragment F on User { name: __typename }",
                    "Fragment \"F\" cannot be spread here",
                ),
                (
                    "{ __typename ...F } fragment F on Query { a: __typename } fragment F on Query { b: __typename }",
                    "fragment F is defined twice",
                ),
                (
                    "{ __typename } fragment Unused on NonExistent { bogus }",
                    "Unknown type \"NonExistent\"",
                ),
                (
                    "{ __typename ...F } fragment F on Query @skip(if: true) { a: __typename }",
                    "Directive \"skip\" may not be used on \"FRAGMENT_DEFINITION\"",
                ),
                (
                    "query($id: ID) { User(docID: $id) { name } }",
                    "Variable \"$id\" of type \"ID\" used in position expecting type \"[ID!]\".",
                ),
                (
                    "query($n: String) { User(limit: $n) { name } }",
                    "Variable \"$n\" of type \"String\" used in position expecting type \"Int\".",
                ),
                (
                    "query($id: ID) { User { _version { links(docID: $id) { cid } } } }",
                    "Variable \"$id\" of type \"ID\" used in position expecting type \"[ID!]\".",
                ),
                (
                    "query($id: ID) { User { _version { heads(cid: $id) { cid } } } }",
                    "Variable \"$id\" of type \"ID\" used in position expecting type \"[ID!]\".",
                ),
                (
                    "query($id: ID) { _commits { heads(docID: $id) { cid } } }",
                    "Variable \"$id\" of type \"ID\" used in position expecting type \"[ID!]\".",
                ),
                (
                    "query($n: String) { _commits { links(filter: {height: {_eq: $n}}) { cid } } }",
                    "Variable \"$n\" of type \"String\" used in position expecting type \"Int\".",
                ),
                (
                    "query($f: String) { _commits { COUNT(field: $f) } }",
                    "Variable \"$f\" of type \"String\" used in position expecting type \"commitCountFieldArg\".",
                ),
                (
                    "query($f: String) { _commits { SUM(field: $f) } }",
                    "Variable \"$f\" of type \"String\" used in position expecting type \"commitNumericFieldArg\".",
                ),
                (
                    "query($f: String) { _commits { AVG(field: $f) } }",
                    "Variable \"$f\" of type \"String\" used in position expecting type \"commitNumericFieldArg\".",
                ),
                (
                    "query($f: String) { _commits { MIN(field: $f) } }",
                    "Variable \"$f\" of type \"String\" used in position expecting type \"commitNumericFieldArg\".",
                ),
                (
                    "query($f: String) { _commits { MAX(field: $f) } }",
                    "Variable \"$f\" of type \"String\" used in position expecting type \"commitNumericFieldArg\".",
                ),
                (
                    "query($skip: String) { _commits { signature { identity @skip(if: $skip) } } }",
                    "Variable \"$skip\" of type \"String\" used in position expecting type \"Boolean!\".",
                ),
                (
                    "query($skip: String) { User { _version { signature { identity @include(if: $skip) } } } }",
                    "Variable \"$skip\" of type \"String\" used in position expecting type \"Boolean!\".",
                ),
                (
                    "query($id: ID) { _commits(groupBy: [docID]) { GROUP { heads(cid: $id) { cid } } } }",
                    "Variable \"$id\" of type \"ID\" used in position expecting type \"[ID!]\".",
                ),
                (
                    "query($id: ID) { User { _version { GROUP { links(docID: $id) { cid } } } } }",
                    "Variable \"$id\" of type \"ID\" used in position expecting type \"[ID!]\".",
                ),
                (
                    "query($n: String) { User { COUNT(_version: {limit: $n}) } }",
                    "Variable \"$n\" of type \"String\" used in position expecting type \"Int\".",
                ),
                (
                    "query($n: String) { User { COUNT(_version: {offset: $n}) } }",
                    "Variable \"$n\" of type \"String\" used in position expecting type \"Int\".",
                ),
                (
                    "query($n: String) { User(filter: {age: {_eq: $n}}) { name } }",
                    "Variable \"$n\" of type \"String\" used in position expecting type \"Int\".",
                ),
                (
                    "query($n: Int) { User(order: {name: $n}) { name } }",
                    "Variable \"$n\" of type \"Int\" used in position expecting type \"Ordering\".",
                ),
                (
                    "mutation($id: ID) { delete_User(docID: $id) { _docID } }",
                    "Variable \"$id\" of type \"ID\" used in position expecting type \"[ID!]\".",
                ),
                (
                    "query($skip: String) { User @skip(if: $skip) { name } }",
                    "Variable \"$skip\" of type \"String\" used in position expecting type \"Boolean!\".",
                ),
            ] {
                let response = runner.execute(QueryRequest::new(query)).await;
                let [error] = response.errors.as_slice() else {
                    panic!("expected one error for {query}, got {:?}", response.errors);
                };
                assert!(error.message.contains(expected), "{query}: {error:?}");
            }

            let mut query = "{ __typename ...F0 }".to_string();
            for index in 0..1000 {
                query.push_str(&format!(
                    " fragment F{index} on Query {{ ...F{} }}",
                    index + 1
                ));
            }
            query.push_str(" fragment F1000 on Query { nested: __typename }");
            let response = runner.execute(QueryRequest::new(query)).await;
            assert!(
                response
                    .errors
                    .iter()
                    .any(|error| error.message.contains("recursion depth")),
                "{:?}",
                response.errors
            );
        })
        .unwrap();
    }

    fn data(response: crate::executor::QueryResponse) -> JsonValue {
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        response.data.expect("data")
    }
}
