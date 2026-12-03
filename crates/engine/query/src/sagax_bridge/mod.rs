//! Embedded `sagax` vectorized/JIT query engine bridge for DefraDB.

pub mod dialect;
pub mod exec;
pub mod lower;

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use regolith::sync::ArrayQueue;
use sagax::{
    ArtifactOrigin, CacheConfig, Catalog, CollectionId, CollectionSchema, Dialect, Digest32,
    EngineBuilder, FieldEncoding, FieldId, FieldSchema, LayoutEncoding, LayoutField, LayoutId,
    LayoutRegistry, LayoutSpec, MemoryCatalog, PlanArtifact, PlanDisseminationCallback, PlanEvent,
    PlanEventKind, PlanKey, PreparedPlan, Result as SagaxResult, SagaxEngine, Workspace,
};
use schema::CollectionVersion;

use self::dialect::{scalar_kind_to_sagax, DefraDialect, DefraFallbackDecoder};
use self::lower::LoweredQuery;
use crate::error::{QueryError, Result};

/// Fixed deterministic collection identifier assigned to every isolated
/// per-collection `sagax` engine so compiled plan artifacts and [`PlanKey`]s
/// are portable across peers sharing the same [`CollectionVersion`].
pub(crate) const SAGAX_COLLECTION_ID: CollectionId = CollectionId(1);

/// Maximum buffered PINC plan events kept in memory awaiting drain.
pub const MAX_PINC_EVENT_QUEUE_ITEMS: usize = 64;

/// Maximum buffered PINC plan event payload bytes kept in memory awaiting drain.
pub const MAX_PINC_EVENT_QUEUE_BYTES: usize = 256 * 1024;

/// Maximum cached parameterless GraphQL query entries in [`SagaxRuntime`].
pub const MAX_GRAPHQL_CACHE_ENTRIES: usize = 512;

/// Maximum estimated byte footprint of [`SagaxRuntime::graphql_cache`].
pub const MAX_GRAPHQL_CACHE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum cached prepared plans per [`CollectionEngine`].
pub const MAX_PREPARED_CACHE_ENTRIES: usize = 512;

/// Configuration knobs for [`SagaxRuntime`].
#[derive(Clone, Debug)]
pub struct SagaxConfig {
    /// Soft cap for compiled plan + bytecode memory cache.
    pub max_cache_bytes: usize,
    /// Estimated interpreter nanoseconds threshold triggering background JIT compilation.
    pub compile_threshold_ns: u64,
    /// Force JIT multi-filter compilation regardless of SIMD heuristic.
    pub force_jit_multi_filter: bool,
    /// Enable fast-path GraphQL query text cache for repeated parameterless root selects.
    pub enable_graphql_cache: bool,
}

impl Default for SagaxConfig {
    fn default() -> Self {
        Self {
            max_cache_bytes: 64 * 1024 * 1024,
            compile_threshold_ns: 250_000,
            force_jit_multi_filter: false,
            enable_graphql_cache: true,
        }
    }
}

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
            while self.event_bytes.load(Ordering::Relaxed).saturating_add(ev_bytes)
                > MAX_PINC_EVENT_QUEUE_BYTES
            {
                let Some(old) = self.events.pop() else {
                    break;
                };
                sub_saturating(&self.event_bytes, plan_event_bytes(&old));
                self.dropped_events.fetch_add(1, Ordering::Relaxed);
            }
            self.event_bytes.fetch_add(ev_bytes, Ordering::Relaxed);
            match self.events.push(event) {
                Ok(()) => return,
                Err(returned) => {
                    sub_saturating(&self.event_bytes, ev_bytes);
                    event = returned;
                    if let Some(old) = self.events.pop() {
                        sub_saturating(&self.event_bytes, plan_event_bytes(&old));
                        self.dropped_events.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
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

/// Per-collection `sagax` engine, field mapping, layout metadata, and warm plan cache.
pub struct CollectionEngine {
    pub(crate) engine: SagaxEngine,
    pub(crate) catalog_version: u64,
    pub(crate) layout_digest: Digest32,
    pub(crate) dialect_digest: Digest32,
    /// `FieldId(idx)` -> `(field_name, sagax::DataType)`
    pub(crate) fields: Vec<(String, sagax::DataType)>,
    /// Field name -> `FieldId`
    pub(crate) field_ids: rapidhash::RapidHashMap<String, FieldId>,
    /// Lock-free prepared plan cache keyed by canonical `plan_bytes`.
    pub(crate) prepared_cache: HopscotchMap<Vec<u8>, Arc<PreparedPlan>, RandomState>,
    prepared_cache_entries: AtomicUsize,
}

impl CollectionEngine {
    /// Build a [`CollectionEngine`] for `collection` registering all supported scalar fields
    /// under `LayoutEncoding::DefraDfv1`.
    pub(crate) fn build(
        collection: &Arc<CollectionVersion>,
        config: &SagaxConfig,
        disseminator: Arc<PincPlanDisseminator>,
    ) -> Result<Self> {
        let mut catalog = MemoryCatalog::new(1);
        let dialect = Arc::new(DefraDialect::new());
        let dialect_digest = dialect.digest();

        let mut schema_fields = Vec::new();
        let mut layout_fields = Vec::new();
        let mut field_names = Vec::new();
        let mut fields = Vec::new();
        let mut field_ids = rapidhash::RapidHashMap::default();

        for desc in &collection.fields {
            let Some(dt) = scalar_kind_to_sagax(&desc.kind) else {
                continue;
            };
            let idx = fields.len();
            let fid = FieldId(idx as u32);
            schema_fields.push(FieldSchema {
                id: fid,
                name: desc.name.clone(),
                data_type: dt.clone(),
                nullable: true,
            });
            layout_fields.push(LayoutField {
                field_id: fid,
                wire_tag: idx as u32,
                data_type: dt.clone(),
                encoding: FieldEncoding::DefraCborScalar,
            });
            field_names.push(desc.name.clone());
            fields.push((desc.name.clone(), dt));
            field_ids.insert(desc.name.clone(), fid);
        }

        catalog.insert_collection(CollectionSchema {
            id: SAGAX_COLLECTION_ID,
            name: collection.name.clone(),
            fields: schema_fields,
        });
        let catalog_version = catalog.version();

        let mut layouts = LayoutRegistry::new();
        layouts.register(LayoutSpec {
            id: LayoutId::CollectionValue(SAGAX_COLLECTION_ID),
            encoding: LayoutEncoding::DefraDfv1(field_names.clone()),
            fields: layout_fields,
        });
        let layout_digest = layouts.digest();

        let fallback = Arc::new(DefraFallbackDecoder::new(
            collection.clone(),
            field_names,
        ));
        let cache = CacheConfig::memory()
            .max_memory(config.max_cache_bytes as u64)
            .build()
            .map_err(|e| QueryError::execution(format!("sagax cache config error: {e}")))?;

        let engine = EngineBuilder::new()
            .catalog(Arc::new(catalog))
            .dialect(dialect)
            .layouts(Arc::new(layouts))
            .fallback_decoder(fallback)
            .cache(cache)
            .compile_threshold_ns(config.compile_threshold_ns)
            .force_jit_multi_filter(config.force_jit_multi_filter)
            .on_plan_event(disseminator)
            .build()
            .map_err(|e| QueryError::execution(format!("sagax engine build error: {e}")))?;

        Ok(Self {
            engine,
            catalog_version,
            layout_digest,
            dialect_digest,
            fields,
            field_ids,
            prepared_cache: HopscotchMap::with_hasher(RandomState::default()),
            prepared_cache_entries: AtomicUsize::new(0),
        })
    }

    /// Look up field id & data type by field name.
    pub(crate) fn field(&self, name: &str) -> Option<(FieldId, sagax::DataType)> {
        let fid = *self.field_ids.get(name)?;
        let dt = self.fields.get(fid.0 as usize)?.1.clone();
        Some((fid, dt))
    }

    /// Compute canonical [`PlanKey`] for encoded `plan_bytes`.
    pub(crate) fn plan_key(&self, plan_bytes: &[u8]) -> PlanKey {
        let mut buf = Vec::with_capacity(128 + plan_bytes.len());
        PlanKey::write_into(
            &mut buf,
            self.catalog_version,
            self.layout_digest,
            self.dialect_digest,
            plan_bytes,
        );
        PlanKey::from_bytes(&buf)
    }

    /// Prepare `plan_bytes` (hitting the lock-free `prepared_cache` on warm calls).
    pub(crate) fn prepare_cached(&self, plan_bytes: &[u8]) -> SagaxResult<Arc<PreparedPlan>> {
        if let Some(cached) = self.prepared_cache.get(plan_bytes) {
            return Ok(cached);
        }
        let prep = with_thread_workspace(|ws| self.engine.prepare(ws, plan_bytes))?;
        let arc = Arc::new(prep);
        if self.prepared_cache_entries.load(Ordering::Relaxed) < MAX_PREPARED_CACHE_ENTRIES {
            let prev = self.prepared_cache.insert(plan_bytes.to_vec(), arc.clone());
            if prev.is_none() {
                self.prepared_cache_entries.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(arc)
    }

    /// Drive pending background compilation / persistence jobs cleanly off workers.
    pub fn drain_background_jobs(&self) -> usize {
        let mut count = 0;
        while self.engine.run_job() {
            count += 1;
        }
        count
    }

    /// Return live `sagax` engine metrics (compiles, hits, misses, cache usage).
    pub fn metrics(&self) -> sagax::EngineMetricsSnapshot {
        self.engine.metrics()
    }
}

/// Cached lowered query entry keyed by raw GraphQL text.
#[derive(Clone)]
pub(crate) struct CachedGraphQlEntry {
    pub(crate) version_id: String,
    pub(crate) collection_name: String,
    pub(crate) output_key: String,
    pub(crate) parsed: crate::query_parse::ParsedOperation,
    pub(crate) lowered: Arc<LoweredQuery>,
}

/// Runtime shared across [`QueryRunner`](crate::QueryRunner) clones owning per-collection
/// `sagax` engines, the PINC plan disseminator, and the GraphQL query cache.
pub struct SagaxRuntime {
    pub(crate) runtime_id: u64,
    config: SagaxConfig,
    disseminator: Arc<PincPlanDisseminator>,
    engines: HopscotchMap<String, Arc<CollectionEngine>, RandomState>,
    pub(crate) graphql_cache: HopscotchMap<String, Arc<CachedGraphQlEntry>, RandomState>,
    graphql_cache_entries: AtomicUsize,
    graphql_cache_bytes: AtomicUsize,
}

static NEXT_RUNTIME_ID: AtomicU64 = AtomicU64::new(1);

impl Default for SagaxRuntime {
    fn default() -> Self {
        Self::new(SagaxConfig::default())
    }
}

impl SagaxRuntime {
    /// Construct a new [`SagaxRuntime`].
    pub fn new(config: SagaxConfig) -> Self {
        Self {
            runtime_id: NEXT_RUNTIME_ID.fetch_add(1, Ordering::Relaxed),
            config,
            disseminator: Arc::new(PincPlanDisseminator::new()),
            engines: HopscotchMap::with_hasher(RandomState::default()),
            graphql_cache: HopscotchMap::with_hasher(RandomState::default()),
            graphql_cache_entries: AtomicUsize::new(0),
            graphql_cache_bytes: AtomicUsize::new(0),
        }
    }

    /// Insert a cached parameterless GraphQL entry if within bounded count and byte limits.
    pub(crate) fn insert_graphql_cache(
        &self,
        query_text: String,
        entry: Arc<CachedGraphQlEntry>,
    ) -> bool {
        if self.graphql_cache.get(&query_text).is_some() {
            return true;
        }
        let entry_bytes = std::mem::size_of::<CachedGraphQlEntry>()
            + query_text.len()
            + entry.version_id.len()
            + entry.collection_name.len()
            + entry.output_key.len()
            + entry.lowered.plan_bytes.len();
        if self.graphql_cache_entries.load(Ordering::Relaxed) >= MAX_GRAPHQL_CACHE_ENTRIES {
            return false;
        }
        if self
            .graphql_cache_bytes
            .load(Ordering::Relaxed)
            .saturating_add(entry_bytes)
            > MAX_GRAPHQL_CACHE_BYTES
        {
            return false;
        }
        let prev = self.graphql_cache.insert(query_text, entry);
        if prev.is_none() {
            self.graphql_cache_entries.fetch_add(1, Ordering::Relaxed);
            self.graphql_cache_bytes
                .fetch_add(entry_bytes, Ordering::Relaxed);
        }
        true
    }

    /// Return the runtime configuration.
    pub fn config(&self) -> &SagaxConfig {
        &self.config
    }

    /// Return the PINC plan disseminator handle.
    pub fn disseminator(&self) -> &Arc<PincPlanDisseminator> {
        &self.disseminator
    }

    /// Get or construct the [`CollectionEngine`] bound to `collection.version_id`.
    pub fn collection_engine(
        &self,
        collection: &Arc<CollectionVersion>,
    ) -> Result<Arc<CollectionEngine>> {
        if let Some(existing) = self.engines.get(&collection.version_id) {
            return Ok(existing);
        }
        let built = Arc::new(CollectionEngine::build(
            collection,
            &self.config,
            self.disseminator.clone(),
        )?);
        let inserted = self
            .engines
            .get_or_insert(collection.version_id.clone(), built);
        Ok(inserted)
    }

    /// Export a serialized [`PlanArtifact`] (wire bytes) by `plan_bytes` for PINC broadcast.
    pub fn export_plan_artifact(
        &self,
        collection: &Arc<CollectionVersion>,
        plan_bytes: &[u8],
        include_bytecode: bool,
    ) -> Result<Option<Vec<u8>>> {
        let engine = self.collection_engine(collection)?;
        let _ = engine.prepare_cached(plan_bytes);
        let _ = engine.drain_background_jobs();
        let key = engine.plan_key(plan_bytes);
        let Some(artifact) = engine.engine.export_plan_by_key(&key, include_bytecode) else {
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
        let engine = self.collection_engine(collection)?;
        let artifact = PlanArtifact::decode(wire)
            .map_err(|e| QueryError::execution(format!("plan artifact decode failed: {e}")))?;
        let key = engine
            .engine
            .import_plan_artifact(&artifact, ArtifactOrigin::RemotePeer, true)
            .map_err(|e| QueryError::execution(format!("plan artifact import failed: {e}")))?;
        let _ = engine.drain_background_jobs();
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
        let engine = self.collection_engine(collection)?;
        Ok(lower::lower_select(select, collection, &engine, false)?.map(|l| l.plan_bytes))
    }

    /// Drain background jobs on all initialized collection engines and return total jobs run.
    pub fn drain_all_jobs(&self) -> usize {
        let mut total = 0;
        for (_, engine) in self.engines.iter() {
            total += engine.drain_background_jobs();
        }
        total
    }
}

thread_local! {
    static WORKSPACE: RefCell<Workspace> = RefCell::new(Workspace::new());
}

/// Borrow the thread-local [`Workspace`] strictly synchronously (never across `.await`).
pub(crate) fn with_thread_workspace<R>(f: impl FnOnce(&mut Workspace) -> R) -> R {
    WORKSPACE.with(|cell| {
        let mut ws = cell.borrow_mut();
        f(&mut ws)
    })
}
