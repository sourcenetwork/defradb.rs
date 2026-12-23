//! Embedded `sagax` vectorized/JIT query engine bridge for DefraDB.

pub(crate) mod access;
pub(crate) mod binding;
pub mod dialect;
pub mod exec;
pub mod lower;
mod lowered_size;
pub(crate) mod remembered;
pub mod sharing;

use std::cell::RefCell;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use regolith::sync::{ArrayQueue, Atom, OnceCell};
use sagax::{
    ArtifactOrigin, CacheConfig, CompilePolicy, Dialect, Digest32, EngineBuilder, JobNotifier,
    KeptPlan, PlanArtifact, PlanDisseminationCallback, PlanEvent, PlanEventKind, PlanKey,
    PreparedPlan, Result as SagaxResult, SagaxEngine, Workspace,
};
use schema::CollectionVersion;

use self::binding::{Bindings, CollectionBinding};
use self::dialect::{DefraDialect, DefraFallbackDecoder};
use self::remembered::RememberedQuery;
use self::sharing::SharingCounters;
use crate::error::{QueryError, Result};

/// Maximum buffered PINC plan events kept in memory awaiting drain.
pub const MAX_PINC_EVENT_QUEUE_ITEMS: usize = 64;

/// Maximum buffered PINC plan event payload bytes kept in memory awaiting drain.
pub const MAX_PINC_EVENT_QUEUE_BYTES: usize = 256 * 1024;

/// A node holds remembered queries in at most this share of its compiled queries memory.
const REMEMBERED_SHARE: u64 = 16;

/// Default cap on the on-disk plan cache.
pub const DEFAULT_MAX_DISK_BYTES: u64 = 512 * 1024 * 1024;

/// Whether `collection` can be served by the `sagax` compiled fast path.
///
/// Policied collections (`collection.policy.is_some()`) are supported via
/// `PlanNode::AccessGate` and bitmask evaluation; collections with an
/// unresolved `policy_cid` (`policy.is_none()`), views, chunk collections,
/// and embedded-only collections stay on the existing engine.
pub fn is_sagax_eligible_collection(collection: &CollectionVersion) -> bool {
    (collection.policy.is_some() || collection.policy_cid.is_none())
        && collection.query.is_none()
        && collection.chunk_of.is_none()
        && !collection.is_embedded_only
}

/// Wakes the host's job runner so it calls [`SagaxRuntime::run_job`] off the database workers.
pub type JobWaker = Arc<dyn Fn() + Send + Sync>;

/// Configuration knobs for [`SagaxRuntime`].
#[derive(Clone)]
pub struct SagaxConfig {
    /// Directory of the on-disk plan cache; `None` keeps plans in memory only.
    pub cache_dir: Option<PathBuf>,
    /// Cap on the on-disk plan cache.
    pub max_disk_bytes: u64,
    /// Cap on the in-memory plan cache.
    pub max_memory_bytes: u64,
    /// When a plan asks for native code.
    pub compile_policy: CompilePolicy,
    /// Force JIT multi-filter compilation regardless of SIMD heuristic.
    pub force_jit_multi_filter: bool,
    /// Enable fast-path GraphQL query text cache for repeated parameterless root selects.
    pub enable_graphql_cache: bool,
    /// Key that signs the on-disk plan cache's records.
    pub integrity_key: Option<[u8; 32]>,
    /// Key that encrypts the plan bytes in the on-disk plan cache.
    pub plan_encryption_key: Option<[u8; 32]>,
    /// How the on-disk plan cache writes its files; `None` uses the operating system's calls.
    pub file_ops: Option<Arc<dyn sagax::FileOps>>,
}

impl fmt::Debug for SagaxConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key = |k: &Option<[u8; 32]>| if k.is_some() { "Some(..)" } else { "None" };
        f.debug_struct("SagaxConfig")
            .field("cache_dir", &self.cache_dir)
            .field("max_disk_bytes", &self.max_disk_bytes)
            .field("max_memory_bytes", &self.max_memory_bytes)
            .field("compile_policy", &self.compile_policy)
            .field("force_jit_multi_filter", &self.force_jit_multi_filter)
            .field("enable_graphql_cache", &self.enable_graphql_cache)
            .field(
                "integrity_key",
                &format_args!("{}", key(&self.integrity_key)),
            )
            .field(
                "plan_encryption_key",
                &format_args!("{}", key(&self.plan_encryption_key)),
            )
            .field("file_ops", &self.file_ops.as_ref().map(|_| ".."))
            .finish()
    }
}

impl Default for SagaxConfig {
    fn default() -> Self {
        Self {
            cache_dir: None,
            max_disk_bytes: DEFAULT_MAX_DISK_BYTES,
            max_memory_bytes: 64 * 1024 * 1024,
            compile_policy: CompilePolicy::default(),
            force_jit_multi_filter: false,
            enable_graphql_cache: true,
            integrity_key: None,
            plan_encryption_key: None,
            file_ops: None,
        }
    }
}

/// What a node's compiled queries have done since it started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompiledQueryStats {
    /// Queries answered by a compiled plan.
    pub answered: u64,
    /// Queries answered from a remembered request, with no parsing or planning.
    pub repeated: u64,
    /// Query shapes prepared for the first time.
    pub prepared: u64,
    /// Query shapes compiled to machine code.
    pub compiled: u64,
    /// Query shapes read back from the on-disk cache.
    pub loaded: u64,
    /// Query shapes told to peers.
    pub shared: u64,
    /// Query shapes a peer told that this node prepared.
    pub received: u64,
    /// Messages from peers this node dropped: of another format, too large, not fitting its
    /// collections, or over a full inbox.
    pub refused: u64,
    /// Query shapes this node compiled that did not reach its peers.
    pub unsent: u64,
}

/// Keeps a hot counter on a cache line of its own.
#[repr(align(128))]
struct CacheLine<T>(T);

/// Snapshot of PINC plan dissemination activity observed by [`PincPlanDisseminator`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PincDisseminationStats {
    pub lowered_count: u64,
    pub compiled_count: u64,
    pub loaded_count: u64,
    pub imported_count: u64,
    pub dropped_events: u64,
}

type PlanEventHook = Arc<dyn Fn(PlanEvent) + Send + Sync>;

fn plan_event_bytes(event: &PlanEvent) -> usize {
    std::mem::size_of::<PlanEvent>()
        + event.artifact.plan_bytes.len()
        + event.artifact.bytecode_bytes.as_ref().map_or(0, Vec::len)
}

fn sub_saturating(counter: &AtomicUsize, delta: usize) {
    let _ = counter.try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
        Some(cur.saturating_sub(delta))
    });
}

/// Thread-safe, lock-free PINC plan dissemination bridge capturing `sagax`
/// background compilation events with a strictly bounded buffer and providing
/// portable artifact export/import.
pub struct PincPlanDisseminator {
    events: ArrayQueue<PlanEvent>,
    event_bytes: AtomicUsize,
    lowered_count: AtomicU64,
    compiled_count: AtomicU64,
    loaded_count: AtomicU64,
    imported_count: AtomicU64,
    dropped_events: AtomicU64,
    hook: HopscotchMap<u8, PlanEventHook, RandomState>,
}

impl Default for PincPlanDisseminator {
    fn default() -> Self {
        Self::new()
    }
}

impl PincPlanDisseminator {
    /// Create an empty disseminator with no initial hook.
    pub fn new() -> Self {
        Self {
            events: ArrayQueue::new(MAX_PINC_EVENT_QUEUE_ITEMS),
            event_bytes: AtomicUsize::new(0),
            lowered_count: AtomicU64::new(0),
            compiled_count: AtomicU64::new(0),
            loaded_count: AtomicU64::new(0),
            imported_count: AtomicU64::new(0),
            dropped_events: AtomicU64::new(0),
            hook: HopscotchMap::with_hasher(RandomState::default()),
        }
    }

    /// Install a callback invoked synchronously whenever `sagax` emits a [`PlanEvent`].
    /// Intended for PINC networking layer integration to push `artifact.encode()` to peers.
    pub fn set_hook(&self, hook: PlanEventHook) {
        self.hook.insert(0, hook);
    }

    /// Drain buffered [`PlanEvent`]s emitted since the previous drain call.
    pub fn drain_events(&self) -> Vec<PlanEvent> {
        let mut drained = Vec::new();
        while let Some(ev) = self.events.pop() {
            sub_saturating(&self.event_bytes, plan_event_bytes(&ev));
            drained.push(ev);
        }
        drained
    }

    /// Current estimated buffered bytes in the pending event queue.
    pub fn buffered_bytes(&self) -> usize {
        self.event_bytes.load(Ordering::Relaxed)
    }

    /// Read cumulative lifecycle counters.
    pub fn stats(&self) -> PincDisseminationStats {
        PincDisseminationStats {
            lowered_count: self.lowered_count.load(Ordering::Relaxed),
            compiled_count: self.compiled_count.load(Ordering::Relaxed),
            loaded_count: self.loaded_count.load(Ordering::Relaxed),
            imported_count: self.imported_count.load(Ordering::Relaxed),
            dropped_events: self.dropped_events.load(Ordering::Relaxed),
        }
    }

    fn push_bounded(&self, mut event: PlanEvent) {
        let ev_bytes = plan_event_bytes(&event);
        if ev_bytes > MAX_PINC_EVENT_QUEUE_BYTES {
            self.dropped_events.fetch_add(1, Ordering::Relaxed);
            return;
        }
        for _ in 0..MAX_PINC_EVENT_QUEUE_ITEMS {
            let reserved = self
                .event_bytes
                .try_update(Ordering::AcqRel, Ordering::Relaxed, |cur| {
                    cur.checked_add(ev_bytes)
                        .filter(|sum| *sum <= MAX_PINC_EVENT_QUEUE_BYTES)
                })
                .is_ok();
            if reserved {
                match self.events.push(event) {
                    Ok(()) => return,
                    Err(returned) => {
                        sub_saturating(&self.event_bytes, ev_bytes);
                        event = returned;
                    }
                }
            }
            let Some(old) = self.events.pop() else {
                break;
            };
            sub_saturating(&self.event_bytes, plan_event_bytes(&old));
            self.dropped_events.fetch_add(1, Ordering::Relaxed);
        }
        self.dropped_events.fetch_add(1, Ordering::Relaxed);
    }
}

impl PlanDisseminationCallback for PincPlanDisseminator {
    fn should_disseminate(&self, _key: &PlanKey, _kind: PlanEventKind) -> bool {
        true
    }

    fn on_plan_event(&self, event: PlanEvent) {
        match event.kind {
            PlanEventKind::Lowered => {
                self.lowered_count.fetch_add(1, Ordering::Relaxed);
            }
            PlanEventKind::Compiled => {
                self.compiled_count.fetch_add(1, Ordering::Relaxed);
            }
            PlanEventKind::LoadedFromDisk => {
                self.loaded_count.fetch_add(1, Ordering::Relaxed);
            }
            PlanEventKind::ImportedFromPeer => {
                self.imported_count.fetch_add(1, Ordering::Relaxed);
            }
        }
        if let Some(hook) = self.hook.get(&0) {
            hook(event.clone());
        }
        self.push_bounded(event);
    }
}

struct RuntimeNotifier {
    waker: OnceCell<JobWaker>,
}

impl JobNotifier for RuntimeNotifier {
    fn nudge(&self) {
        if let Some(waker) = self.waker.get() {
            waker();
        }
    }
}

/// Runtime shared across [`QueryRunner`](crate::QueryRunner) clones owning the one `sagax`
/// engine of a database, the PINC plan disseminator, and the GraphQL query cache.
pub struct SagaxRuntime {
    pub(crate) runtime_id: u64,
    config: SagaxConfig,
    disseminator: Arc<PincPlanDisseminator>,
    engine: SagaxEngine,
    bindings: Arc<Atom<Bindings>>,
    dialect_digest: Digest32,
    notifier: Arc<RuntimeNotifier>,
    sharing: Arc<SharingCounters>,
    answered: CacheLine<AtomicU64>,
    repeated: CacheLine<AtomicU64>,
    remembered: inputs::Cache<String, Arc<RememberedQuery>>,
    remembered_budget: usize,
}

static NEXT_RUNTIME_ID: AtomicU64 = AtomicU64::new(1);

impl SagaxRuntime {
    /// Construct a new [`SagaxRuntime`] with its one engine.
    pub fn new(config: SagaxConfig) -> Result<Self> {
        let disseminator = Arc::new(PincPlanDisseminator::new());
        let dialect = Arc::new(DefraDialect::new());
        let dialect_digest = dialect.digest();
        let initial = Bindings::default();
        let catalog = initial.catalog();
        let layouts = initial.layouts();
        let bindings = Arc::new(Atom::new(initial));
        let cache = match &config.cache_dir {
            Some(dir) => {
                let mut builder = CacheConfig::dir(dir)
                    .max_bytes(config.max_disk_bytes)
                    .max_memory(config.max_memory_bytes);
                if let Some(key) = config.integrity_key {
                    builder = builder.integrity_key(key);
                }
                if let Some(key) = config.plan_encryption_key {
                    builder = builder.plan_encryption_key(key);
                }
                builder.build()
            }
            None => {
                let mut builder = CacheConfig::memory().max_memory(config.max_memory_bytes);
                if let Some(key) = config.integrity_key {
                    builder = builder.integrity_key(key);
                }
                builder.build()
            }
        }
        .map_err(|e| {
            QueryError::execution(format!("compiled query cache could not be opened: {e}"))
        })?;
        let notifier = Arc::new(RuntimeNotifier {
            waker: OnceCell::new(),
        });
        let mut engine = EngineBuilder::new()
            .catalog(Arc::new(catalog))
            .dialect(dialect)
            .layouts(Arc::new(layouts))
            .fallback_decoder(Arc::new(DefraFallbackDecoder::new(bindings.clone())))
            .cache(cache)
            .compile_policy(config.compile_policy)
            .force_jit_multi_filter(config.force_jit_multi_filter)
            .on_plan_event(disseminator.clone())
            .jobs(notifier.clone());
        if let Some(file_ops) = &config.file_ops {
            engine = engine.file_ops(file_ops.clone());
        }
        let engine = engine
            .build()
            .map_err(|e| QueryError::execution(format!("compiled queries could not start: {e}")))?;
        let remembered_budget = if config.enable_graphql_cache {
            usize::try_from(config.max_memory_bytes / REMEMBERED_SHARE).unwrap_or(usize::MAX)
        } else {
            0
        };
        Ok(Self {
            runtime_id: NEXT_RUNTIME_ID.fetch_add(1, Ordering::Relaxed),
            config,
            disseminator,
            engine,
            bindings,
            dialect_digest,
            notifier,
            sharing: Arc::default(),
            answered: CacheLine(AtomicU64::new(0)),
            repeated: CacheLine(AtomicU64::new(0)),
            remembered: inputs::Cache::new(remembered_budget, None),
            remembered_budget,
        })
    }

    /// The query remembered for this exact request text.
    pub(crate) fn remembered(&self, text: &String) -> Option<Arc<RememberedQuery>> {
        self.remembered.get(text, 0)
    }

    /// Remembers `entry` for this exact request text, evicting the oldest
    /// entries to make room; whether it was kept.
    pub(crate) fn remember(&self, text: &str, entry: RememberedQuery) -> bool {
        let Some(bytes) = entry.charged_bytes(text.len()) else {
            return false;
        };
        self.remembered.insert(
            text.to_owned(),
            Arc::new(entry),
            bytes,
            0,
            self.remembered.generation(),
        )
    }

    /// Count one query answered from a remembered request.
    pub(crate) fn count_repeated(&self) {
        self.repeated.0.fetch_add(1, Ordering::Relaxed);
    }

    /// The bytes the remembered queries are charged now.
    pub fn remembered_bytes(&self) -> usize {
        self.remembered.bytes()
    }

    /// How many queries are remembered now.
    pub fn remembered_len(&self) -> usize {
        self.remembered.len()
    }

    /// The most bytes the remembered queries may be charged.
    pub fn remembered_budget(&self) -> usize {
        self.remembered_budget
    }

    /// Return the runtime configuration.
    pub fn config(&self) -> &SagaxConfig {
        &self.config
    }

    /// Return the PINC plan disseminator handle.
    pub fn disseminator(&self) -> &Arc<PincPlanDisseminator> {
        &self.disseminator
    }

    /// Install the waker called when background jobs are queued; the first call wins.
    pub fn set_job_waker(&self, waker: JobWaker) {
        let _ = self.notifier.waker.set(waker);
    }

    /// Release the compiled-queries directory: from here on this runtime compiles, prepares and
    /// answers nothing from the cache, and a node built over the same store directory in this
    /// process can open it at once. Idempotent; a failure says the cache was busy.
    pub fn close(&self) -> Result<()> {
        self.engine
            .close()
            .map_err(|e| QueryError::execution(format!("compiled queries could not close: {e}")))?;
        // `close` returns at once when a background job holds the cache, and that job finishes the
        // close later: until then the directory is still locked.
        if !self.engine.is_closed() {
            return Err(QueryError::execution(
                "compiled queries could not close: a background job still holds the cache",
            ));
        }
        Ok(())
    }

    /// Run one pending background job; `false` when none is queued.
    pub fn run_job(&self) -> bool {
        self.engine.run_job()
    }

    /// Run background jobs until none is queued and return how many ran.
    pub fn drain_all_jobs(&self) -> usize {
        std::iter::from_fn(|| self.run_job().then_some(())).count()
    }

    /// Count one query answered by a compiled plan.
    pub(crate) fn count_answered(&self) {
        self.answered.0.fetch_add(1, Ordering::Relaxed);
    }

    /// What the compiled queries have done since this runtime started.
    pub fn stats(&self) -> CompiledQueryStats {
        let plans = self.disseminator.stats();
        CompiledQueryStats {
            answered: self.answered.0.load(Ordering::Relaxed),
            repeated: self.repeated.0.load(Ordering::Relaxed),
            prepared: plans.lowered_count,
            compiled: plans.compiled_count,
            loaded: plans.loaded_count,
            shared: self.sharing.shared.load(Ordering::Relaxed),
            received: self.sharing.received.load(Ordering::Relaxed),
            refused: self.sharing.refused.load(Ordering::Relaxed),
            unsent: self.sharing.unsent.load(Ordering::Relaxed),
        }
    }

    /// Return live `sagax` engine metrics (compiles, hits, misses, cache usage).
    pub fn metrics(&self) -> sagax::EngineMetricsSnapshot {
        self.engine.metrics()
    }

    /// The binding of `collection`, registering it with the engine on first sight.
    pub(crate) fn binding(
        &self,
        collection: &Arc<CollectionVersion>,
    ) -> Result<Arc<CollectionBinding>> {
        if let Some(hit) = self.bindings.load().by_version(&collection.version_id) {
            return Ok(hit.clone());
        }
        self.register([collection.clone()]);
        self.bindings
            .load()
            .by_version(&collection.version_id)
            .cloned()
            .ok_or_else(|| {
                QueryError::execution("collection could not be registered with the query engine")
            })
    }

    /// Register every version of `collections` the engine has not seen, all in one snapshot, so
    /// the engine's layouts change once and the on-disk plans recovered under them stay valid.
    pub fn register<I>(&self, collections: I)
    where
        I: IntoIterator<Item = Arc<CollectionVersion>>,
    {
        let all: Vec<_> = collections.into_iter().collect();
        let known = {
            let snap = self.bindings.load();
            all.iter().all(|c| snap.by_version(&c.version_id).is_some())
        };
        if known {
            return;
        }
        self.bindings.rcu(|b| b.with_all(&all));
        self.publish();
    }

    /// The raw `sagax` collection id `collection` is registered under.
    pub fn collection_id(&self, collection: &Arc<CollectionVersion>) -> Result<u32> {
        Ok(self.binding(collection)?.id.0)
    }

    /// Read-only snapshot of the registered catalog state:
    /// `(catalog_version, layout_digest, generation, binding_count)`.
    pub fn catalog_snapshot(&self) -> (u64, Digest32, u64, usize) {
        let snap = self.bindings.load();
        (
            snap.catalog_version,
            snap.layout_digest,
            snap.generation,
            snap.len(),
        )
    }

    /// Whether `version_id` is currently registered in this runtime's bindings.
    pub fn has_binding(&self, version_id: &str) -> bool {
        self.bindings.load().by_version(version_id).is_some()
    }

    /// Hand the current snapshot to the engine, again while a registration raced past it.
    fn publish(&self) {
        loop {
            let (generation, catalog, layouts) = {
                let snap = self.bindings.load();
                (snap.generation, snap.catalog(), snap.layouts())
            };
            self.engine.update_layouts(Arc::new(layouts));
            self.engine.update_catalog(Arc::new(catalog));
            if self.bindings.load().generation == generation {
                break;
            }
        }
    }

    /// Prepare `plan_bytes` into an owned plan, served from the engine's cache when warm.
    pub(crate) fn prepare_kept(&self, plan_bytes: &[u8]) -> SagaxResult<KeptPlan> {
        with_thread_workspace(|ws| self.engine.prepare(ws, plan_bytes).map(PreparedPlan::keep))
    }

    /// Compute canonical [`PlanKey`] for encoded `plan_bytes`.
    pub(crate) fn plan_key(&self, plan_bytes: &[u8]) -> PlanKey {
        let (catalog_version, layout_digest) = {
            let snap = self.bindings.load();
            (snap.catalog_version, snap.layout_digest)
        };
        let mut buf = Vec::with_capacity(128 + plan_bytes.len());
        PlanKey::write_into(
            &mut buf,
            catalog_version,
            layout_digest,
            self.dialect_digest,
            plan_bytes,
        );
        PlanKey::from_bytes(&buf)
    }

    /// Export a serialized [`PlanArtifact`] (wire bytes) by `plan_bytes` for PINC broadcast.
    /// Returns `Ok(None)` for plans touching collections under an access policy
    /// (`reqs/defra/node.md`).
    pub fn export_plan_artifact(
        &self,
        collection: &Arc<CollectionVersion>,
        plan_bytes: &[u8],
        include_bytecode: bool,
    ) -> Result<Option<Vec<u8>>> {
        self.binding(collection)?;
        let spec = sagax::decode_plan(plan_bytes)
            .map_err(|e| QueryError::execution(format!("plan export decode failed: {e}")))?;
        let snap = self.bindings.load();
        if sharing::plan_touches_policied_collection(&spec.root, &snap) {
            return Ok(None);
        }
        let _ = self.prepare_kept(plan_bytes);
        let _ = self.drain_all_jobs();
        let key = self.plan_key(plan_bytes);
        let Some(artifact) = self.engine.export_plan_by_key(&key, include_bytecode) else {
            return Ok(None);
        };
        Ok(Some(artifact.encode()))
    }

    /// Import a serialized [`PlanArtifact`] wire payload received from a PINC peer.
    /// Returns the decoded [`PlanKey`] on success.
    pub fn import_plan_artifact(
        &self,
        collection: &Arc<CollectionVersion>,
        wire: &[u8],
    ) -> Result<PlanKey> {
        self.binding(collection)?;
        let artifact = PlanArtifact::decode(wire)
            .map_err(|e| QueryError::execution(format!("plan artifact decode failed: {e}")))?;
        let spec = sagax::decode_plan(&artifact.plan_bytes)
            .map_err(|e| QueryError::execution(format!("plan artifact plan decode failed: {e}")))?;
        let snap = self.bindings.load();
        if !sharing::peer_plan_respects_policies(&spec.root, None, &snap) {
            return Err(QueryError::execution(
                "plan artifact refused: policied collection scan missing valid AccessGate",
            ));
        }
        let key = self
            .engine
            .import_plan_artifact(&artifact, ArtifactOrigin::RemotePeer, true)
            .map_err(|e| QueryError::execution(format!("plan artifact import failed: {e}")))?;
        let _ = self.drain_all_jobs();
        Ok(key)
    }

    /// Parse `query_str` and lower its first root `Select` to canonical `sagax` plan bytes
    /// for PINC dissemination or single-doc subscription compilation.
    pub fn lower_query_plan_bytes(
        &self,
        query_str: &str,
        collection: &Arc<CollectionVersion>,
    ) -> Result<Option<Vec<u8>>> {
        let selects = crate::query_parse::parse_query(query_str)?;
        let Some(select) = selects.first() else {
            return Ok(None);
        };
        Ok(lower::lower_select(select, collection, self, false)?.map(|l| l.plan_bytes))
    }
}

thread_local! {
    static WORKSPACE: RefCell<Workspace> = RefCell::new(Workspace::new());
}

pub(crate) trait WorkspaceCallback<R>: FnOnce(&mut Workspace) -> R {}

impl<R, F> WorkspaceCallback<R> for F where F: FnOnce(&mut Workspace) -> R {}

/// Borrow the thread-local [`Workspace`] strictly synchronously (never across `.await`).
pub(crate) fn with_thread_workspace<R>(f: impl WorkspaceCallback<R>) -> R {
    WORKSPACE.with(|cell| {
        let mut ws = cell.borrow_mut();
        f(&mut ws)
    })
}
