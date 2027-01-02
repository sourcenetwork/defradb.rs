//! The vector index as the collection layer sees it.
//!
//! Owns nothing durable: every method builds an engine over the caller's
//! transaction, uses it, and drops it. That is what keeps index maintenance
//! inside the write that triggered it.

use async_trait::async_trait;
use document::NormalValue;
use schema::{IndexDescription, VectorAlgorithm, VectorIndexDescription};
use storage::corekv::{Reader, ReaderWriter};
use storage::index::CollectionIndex;
use storage::keys::datastore::vector_live_epoch_key;

use super::documents::VectorField;
use super::engine::ann::{Admit, EngineKind, Neighbor, VectorIndexEngine};
#[cfg(not(target_arch = "wasm32"))]
use super::engine::diskann::MergeCrew;
use super::engine::diskann::{
    CodeCache, CodeCaches, DiskAnn, DiskAnnParams, MergeOutcome, MergePlan,
};
use super::engine::dispatch::Engine;
use super::engine::flat::Flat;
use super::engine::hnsw::Hnsw;
use super::engine::ivf::flat::{IvfFlat, IvfFlatParams};
use super::engine::ivf::pq::{IvfPq, IvfPqParams};
use super::engine::ssg::{Ssg, SsgParams};
use super::params::Params;
use super::pending::{self, Backlog, PendingEntry, PendingOp};
use super::store::KvNodeStore;
use super::store::NodeId;
use super::store::VectorNodeStore;
use crate::collection::Collection;
use crate::index::error::{Error, Result};
use defra_core::vector::Element;
use defra_core::vector::Metric;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

mod deferred;
use deferred::Landing;

/// The initial epoch before a durable live pointer has been published.
pub const LIVE_EPOCH: u32 = 0;

pub(crate) async fn read_live_epoch<T>(
    txn: &T,
    collection_short_id: u32,
    index_id: u32,
) -> Result<u32>
where
    T: Reader + ?Sized,
{
    let key = vector_live_epoch_key(collection_short_id, index_id);
    let Some(bytes) = txn.get(&key).await? else {
        return Ok(LIVE_EPOCH);
    };
    let bytes: [u8; 4] = bytes
        .as_ref()
        .try_into()
        .map_err(|_| Error::Other("vector index: malformed live epoch".into()))?;
    Ok(u32::from_be_bytes(bytes))
}

/// A collection's vector index.
#[derive(Debug)]
pub struct VectorIndex {
    collection_short_id: u32,
    desc: IndexDescription,
    vector: VectorIndexDescription,
    params: Params,
    ivfpq: IvfPqParams,
    ivfflat: IvfFlatParams,
    ssg: SsgParams,
    diskann: DiskAnnParams,
    metric: Metric,
    seed: u64,
    codes: Option<Arc<CodeCache>>,
    shared: Option<Arc<CodeCache>>,
    /// For a deferred index whose pending writes a drain will apply: this
    /// node's count of them. Without it a deferred index writes its graph
    /// itself, since nothing would apply or bound the pending set.
    backlog: Option<Arc<Backlog>>,
    /// The pending writes this index made in the current attempt, added to
    /// the backlog once it commits.
    owed: Arc<AtomicU64>,
    /// Whether this index takes a peer's writes: a replicated write always
    /// lands, so a positive `pendingLimit` does not refuse it.
    replicated: bool,
    /// Where a trained DiskANN index reads its full vectors from: the document
    /// each node indexes. `None` until a caller that has the collection hands
    /// it over, and for every other kind.
    vector_field: Option<VectorField>,
    /// What one DiskANN merge may stage, when not the default.
    merge_budget: Option<u64>,
}

impl VectorIndex {
    pub(crate) async fn drop_page(
        &self,
        txn: &mut dyn ReaderWriter,
        after: Option<&[u8]>,
        limit: usize,
    ) -> storage::corekv::Result<(usize, Option<Vec<u8>>)> {
        super::epoch_cleanup::remove_page(txn, self.collection_short_id, self.desc.id, after, limit)
            .await
            .map_err(into_storage)
    }

    /// Fails when the description is not a vector index, or carries parameters
    /// that would let one index creation do unbounded work.
    pub fn try_new(collection_short_id: u32, desc: IndexDescription) -> Result<Self> {
        let vector = *desc
            .vector()
            .ok_or_else(|| Error::Other(format!("index '{}' is not a vector index", desc.name)))?;

        let hnsw = vector.hnsw.unwrap_or_default();
        let mut params = Params::new(hnsw.m as usize);
        params.ef_construction = hnsw.ef_construction as usize;
        params.ef_search = hnsw.ef_search as usize;
        // SSG uses HNSW to build its staging graph too.
        if matches!(
            vector.algorithm,
            VectorAlgorithm::Hnsw | VectorAlgorithm::Ssg
        ) {
            params.validate()?;
        }

        let configured = vector.ivfpq.unwrap_or_default();
        let ivfpq = IvfPqParams {
            nlist: configured.nlist,
            nprobe: configured.nprobe,
            m: configured.m,
            sample_bytes: configured.sample_bytes,
            rerank: configured.rerank,
        };

        let configured = vector.ivfflat.unwrap_or_default();
        let ivfflat = IvfFlatParams {
            nlist: configured.nlist,
            nprobe: configured.nprobe,
            sample_bytes: configured.sample_bytes,
        };

        let configured = vector.ssg.unwrap_or_default();
        let ssg = SsgParams {
            r: configured.r,
            angle: configured.angle,
            pool: configured.pool,
        };
        if vector.algorithm == VectorAlgorithm::Ssg {
            ssg.validate()?;
        }

        let metric = vector.metric.engine_metric();

        // Refused here rather than at query time, so a description that can
        // never answer is rejected where it is created.
        if vector.algorithm == VectorAlgorithm::IvfPq {
            if vector.dimensions != 0 {
                ivfpq.validate_dimensions(vector.dimensions as usize)?;
            }
            IvfPq::try_new(super::store::MemoryNodeStore::new(), metric, ivfpq, 0)?;
        }
        if vector.algorithm == VectorAlgorithm::IvfFlat {
            IvfFlat::try_new(super::store::MemoryNodeStore::new(), metric, ivfflat, 0)?;
        }
        let diskann = DiskAnnParams::from(vector.diskann_params());
        if vector.algorithm == VectorAlgorithm::DiskAnn {
            if vector.dimensions != 0 {
                diskann.validate_dimensions(vector.dimensions as usize)?;
            }
            DiskAnn::try_new(super::store::MemoryNodeStore::new(), metric, diskann, 0)?;
        }

        Ok(Self {
            collection_short_id,
            // Stable across restarts, and distinct per index, so two indexes on
            // one collection do not assign identical layer heights.
            seed: (u64::from(collection_short_id) << 32) | u64::from(desc.id),
            desc,
            vector,
            params,
            ivfpq,
            ivfflat,
            ssg,
            diskann,
            metric,
            codes: None,
            shared: None,
            backlog: None,
            owed: Arc::default(),
            replicated: false,
            vector_field: None,
            merge_budget: None,
        })
    }

    /// Bounds the bytes one [`merge`](Self::merge) stages to `bytes` rather
    /// than [`MERGE_TXN_BYTES`](super::engine::diskann::MERGE_TXN_BYTES), so
    /// a test can drive the splitting without a gigabyte of writes. Any other
    /// index is unchanged.
    pub fn with_merge_budget(mut self, bytes: u64) -> Self {
        self.merge_budget = Some(bytes);
        self
    }

    /// Lets a DiskANN index search with this node's shared caches: its copy of
    /// the pending list and, with resident codes, its codes. Any other index is
    /// unchanged.
    pub fn with_code_caches(mut self, caches: &CodeCaches) -> Self {
        if self.vector.algorithm == VectorAlgorithm::DiskAnn {
            self.codes = Some(caches.get(self.collection_short_id, self.desc.id));
        }
        self
    }

    /// Lets a trained DiskANN index read each node's full vector from the
    /// document it indexes rather than from the node's own value.
    ///
    /// Only a caller holding the collection knows where its documents are, so
    /// an index built without this keeps its vectors in its nodes. Any other
    /// kind is unchanged.
    pub fn reading_documents(mut self, field: Option<VectorField>) -> Self {
        if self.vector.algorithm == VectorAlgorithm::DiskAnn {
            self.vector_field = field;
        }
        self
    }

    /// [`reading_documents`](Self::reading_documents) with the collection the
    /// documents are in: how every site that has one opens the index.
    pub fn over_collection(self, collection: &Collection) -> Self {
        let field = VectorField::on(collection, &self.desc);
        self.reading_documents(field)
    }

    /// Lets a DiskANN index's writes share this node's copy of its quantizer
    /// rather than rebuild it from the stored codebooks on every transaction.
    /// Any other index is unchanged.
    pub fn share_quantizer(&mut self, caches: &CodeCaches) {
        if self.vector.algorithm == VectorAlgorithm::DiskAnn {
            self.shared = Some(caches.get(self.collection_short_id, self.desc.id));
        }
    }

    /// Says where a trained DiskANN index reads its full vectors from, for a
    /// caller that had the collection after the index was built.
    pub fn set_vector_field(&mut self, field: VectorField) {
        if self.vector.algorithm == VectorAlgorithm::DiskAnn {
            self.vector_field = Some(field);
        }
    }

    pub fn vector_description(&self) -> &VectorIndexDescription {
        &self.vector
    }

    /// The DiskANN parameters the index runs with.
    pub fn diskann_params(&self) -> DiskAnnParams {
        self.diskann
    }

    /// The `k` nearest documents to `query`, nearest first.
    pub async fn search<E>(
        &self,
        txn: &mut dyn ReaderWriter,
        query: &[E],
        k: usize,
        effort: Option<usize>,
    ) -> Result<Vec<Neighbor>>
    where
        E: Element,
    {
        self.search_where(txn, query, k, effort, &super::engine::ann::AdmitAll)
            .await
    }

    /// [`search`](Self::search), also answering how many index entries it
    /// read from the transaction, which an execute explain reports as
    /// `indexFetches`.
    pub async fn search_counted<E>(
        &self,
        txn: &mut dyn ReaderWriter,
        query: &[E],
        k: usize,
        effort: Option<usize>,
    ) -> Result<(Vec<Neighbor>, u64)>
    where
        E: Element,
    {
        let prepared = if k == 0 {
            Vec::new()
        } else {
            self.metric.prepare(query)
        };
        self.search_counted_prepared(txn, &prepared, k, effort)
            .await
    }

    async fn search_counted_prepared(
        &self,
        txn: &mut dyn ReaderWriter,
        query: &[f32],
        k: usize,
        effort: Option<usize>,
    ) -> Result<(Vec<Neighbor>, u64)> {
        let epoch = self.live_epoch(txn).await?;
        let pending = self.pending_entries_at(txn, epoch).await?;
        let reads = AtomicU64::new(0);
        let store = self.store_at(txn, epoch).counting_reads(&reads);
        let engine = self.engine_over(store)?;
        let hits = if pending.is_empty() {
            engine
                .search_prepared(query, k, effort, &super::engine::ann::AdmitAll)
                .await?
        } else {
            pending::merge_pending(
                &engine,
                &pending,
                self.metric,
                query,
                k,
                effort,
                &super::engine::ann::AdmitAll,
            )
            .await?
        };
        drop(engine);
        Ok((hits, reads.into_inner()))
    }

    /// [`search`](Self::search) restricted to the documents `admit` accepts.
    pub async fn search_where<E>(
        &self,
        txn: &mut dyn ReaderWriter,
        query: &[E],
        k: usize,
        effort: Option<usize>,
        admit: &dyn Admit,
    ) -> Result<Vec<Neighbor>>
    where
        E: Element,
    {
        let prepared = if k == 0 {
            Vec::new()
        } else {
            self.metric.prepare(query)
        };
        self.search_where_prepared(txn, &prepared, k, effort, admit)
            .await
    }

    async fn search_where_prepared(
        &self,
        txn: &mut dyn ReaderWriter,
        query: &[f32],
        k: usize,
        effort: Option<usize>,
        admit: &dyn Admit,
    ) -> Result<Vec<Neighbor>> {
        let pending = self.pending_entries(txn).await?;
        let engine = self.engine(txn).await?;
        if pending.is_empty() {
            return engine.search_prepared(query, k, effort, admit).await;
        }
        pending::merge_pending(&engine, &pending, self.metric, query, k, effort, admit).await
    }

    /// Returns the configured algorithm behind [`Engine`], so a second
    /// algorithm is a match arm here and nothing else in this file changes.
    async fn engine<'txn>(
        &self,
        txn: &'txn mut dyn ReaderWriter,
    ) -> Result<Engine<KvNodeStore<'txn>>> {
        self.engine_over(self.store(txn).await?)
    }

    fn engine_over<'txn>(&self, store: KvNodeStore<'txn>) -> Result<Engine<KvNodeStore<'txn>>> {
        Ok(match self.vector.algorithm {
            VectorAlgorithm::Hnsw => {
                Engine::Hnsw(Hnsw::new(store, self.metric, self.params, self.seed))
            }
            VectorAlgorithm::Flat => Engine::Flat(Flat::new(store, self.metric)),
            VectorAlgorithm::IvfPq => {
                Engine::IvfPq(IvfPq::try_new(store, self.metric, self.ivfpq, self.seed)?)
            }
            VectorAlgorithm::IvfFlat => Engine::IvfFlat(IvfFlat::try_new(
                store,
                self.metric,
                self.ivfflat,
                self.seed,
            )?),
            VectorAlgorithm::Ssg => Engine::Ssg(Ssg::try_new(
                store,
                self.metric,
                self.params,
                self.ssg,
                self.seed,
            )?),
            VectorAlgorithm::DiskAnn => {
                let engine = DiskAnn::try_new(store, self.metric, self.diskann, self.seed)?;
                Engine::DiskAnn(self.sharing_caches(engine))
            }
        })
    }

    /// Gives the engine one chance to train and build, if it judges enough has
    /// accumulated. Called after a bulk load lands a whole corpus at once,
    /// where asking on every write the way [`save`](Self::save) does would
    /// repeat the same question for every document instead of once at the end.
    pub async fn build_if_needed(&self, txn: &mut dyn ReaderWriter) -> crate::Result<()> {
        let mut engine = self.engine(txn).await?;
        if engine.kind() != EngineKind::Hnsw && engine.should_build().await? {
            engine.build().await?;
        }
        Ok(())
    }

    /// Rebuilds this index if its engine judges a rebuild due, on the caller's
    /// transaction. The background task's entry point for HNSW: it answers
    /// how many pending entries it applied, or `None` when it did nothing so an
    /// idle sweep discards rather than commits. The caller subtracts the count
    /// from the backlog only after the transaction commits.
    pub async fn rebuild_if_due(&self, txn: &mut dyn ReaderWriter) -> crate::Result<Option<usize>> {
        if !self.engine(txn).await?.should_build().await? {
            return Ok(None);
        }
        // A rebuild clears the build it reads, pending entries included.
        let applied = self.apply_all_pending(txn).await?;
        self.engine(txn).await?.build().await?;
        Ok(Some(applied))
    }

    /// The DiskANN merge this index is due, read on `txn`, or `None` when it
    /// is not a DiskANN index or nothing is due.
    ///
    /// Meant for a read-only snapshot: the plan is applied with
    /// [`merge`](Self::merge) on another transaction, which then reads only
    /// the keys it names. A plan whose merge reads enough codes to pay for it
    /// also loads the node's shared codes of the snapshot's version
    /// ([`DiskAnn::load_codes`]), if the index has them and they are not
    /// loaded, so the merge reads them from memory. That load publishes what
    /// it reads to every search, so `txn` must hold committed state only.
    pub async fn merge_plan(&self, txn: &mut dyn ReaderWriter) -> Result<Option<MergePlan>> {
        if self.vector.algorithm != VectorAlgorithm::DiskAnn {
            return Ok(None);
        }
        let engine = self.budgeted_diskann(txn).await?;
        let plan = engine.merge_plan().await?;
        if plan.is_empty() {
            return Ok(None);
        }
        engine.load_codes(&plan).await?;
        Ok(Some(plan))
    }

    /// Applies a plan from [`merge_plan`](Self::merge_plan) on `txn`. It may
    /// stop short of the whole plan to keep the transaction's writes within
    /// the merge budget; the outcome says how far it got.
    pub async fn merge(&self, txn: &mut dyn ReaderWriter, plan: MergePlan) -> Result<MergeOutcome> {
        self.budgeted_diskann(txn).await?.merge(plan).await
    }

    /// [`merge`](Self::merge) on `crew`'s threads. What it commits does not
    /// change.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn merge_with_crew(
        &self,
        txn: &mut dyn ReaderWriter,
        plan: MergePlan,
        crew: MergeCrew,
    ) -> Result<MergeOutcome> {
        let engine = self.budgeted_diskann(txn).await?;
        engine.with_merge_crew(crew).merge(plan).await
    }

    /// Gives back the shared codes that `merged` made old
    /// ([`CodeCache::release_superseded`]). Call it only once the merge's
    /// transaction has committed: a merge that does not commit made none old.
    pub(crate) fn release_merged_codes(&self, merged: &MergeOutcome) {
        if let (Some(codes), Some(version)) = (&self.codes, merged.version) {
            codes.release_superseded(version);
        }
    }

    /// The DiskANN engine on `txn`, holding the merge budget this index was
    /// given. A plan sizes its reads by the budget and a merge stops at it, so
    /// both must see the same one: a plan made under the default budget names
    /// more than a smaller budget's merge can link.
    async fn budgeted_diskann<'txn>(
        &self,
        txn: &'txn mut dyn ReaderWriter,
    ) -> Result<DiskAnn<KvNodeStore<'txn>>> {
        let engine = self.diskann(txn).await?;
        Ok(match self.merge_budget {
            Some(bytes) => engine.with_merge_budget(bytes),
            None => engine,
        })
    }

    async fn diskann<'txn>(
        &self,
        txn: &'txn mut dyn ReaderWriter,
    ) -> Result<DiskAnn<KvNodeStore<'txn>>> {
        // `store` rather than a fresh store: a trained index reads a node's
        // vector from its document, and a merge that encoded an empty one
        // would write edges no search could rank.
        let engine =
            DiskAnn::try_new(self.store(txn).await?, self.metric, self.diskann, self.seed)?;
        Ok(self.sharing_caches(engine))
    }

    /// `engine` reading and filling this node's shared caches, if the index
    /// was given them: its codes and quantizer, or the quantizer alone.
    fn sharing_caches<S>(&self, engine: DiskAnn<S>) -> DiskAnn<S>
    where
        S: VectorNodeStore,
    {
        match (&self.codes, &self.shared) {
            (Some(codes), _) => engine.with_codes(codes.clone()),
            (None, Some(shared)) => engine.with_shared_quantizer(shared.clone()),
            (None, None) => engine,
        }
    }

    async fn live_epoch<T>(&self, txn: &T) -> Result<u32>
    where
        T: Reader + ?Sized,
    {
        read_live_epoch(txn, self.collection_short_id, self.desc.id).await
    }

    fn store_at<'txn>(&self, txn: &'txn mut dyn ReaderWriter, epoch: u32) -> KvNodeStore<'txn> {
        KvNodeStore::new(txn, self.collection_short_id, self.desc.id, epoch)
            .reading_documents(self.vector_field.clone())
    }

    async fn store<'txn>(&self, txn: &'txn mut dyn ReaderWriter) -> Result<KvNodeStore<'txn>> {
        let epoch = self.live_epoch(txn).await?;
        Ok(self.store_at(txn, epoch))
    }

    /// Atomically moves the live pointer to a fresh epoch and records the old
    /// epoch for bounded cleanup. Returns whether this call moved the pointer.
    pub async fn begin_epoch_cleanup(&self, txn: &mut dyn ReaderWriter) -> Result<bool> {
        super::epoch_cleanup::begin(txn, self.collection_short_id, self.desc.id).await
    }

    /// Removes one bounded page of the retired build, including after restart.
    pub async fn cleanup_page(&self, txn: &mut dyn ReaderWriter, limit: usize) -> Result<bool> {
        super::epoch_cleanup::cleanup(txn, self.collection_short_id, self.desc.id, limit).await
    }

    /// The vector a document contributes, if any.
    ///
    /// `None` means the document is simply not in the index, which is the same
    /// answer a null field gives. A vector with no usable direction lands here
    /// too: under cosine it cannot be ranked against anything, so indexing it
    /// would store a point no query could ever return.
    fn vector_of<'v>(&self, values: &'v [NormalValue]) -> Result<Option<Indexable<'v>>> {
        let Some(value) = values.first() else {
            return Ok(None);
        };
        let indexable = match value {
            NormalValue::Float32Array(v) => Indexable::Narrow(v),
            NormalValue::Float64Array(v) => Indexable::Wide(v),
            NormalValue::NillableFloat32Array(Some(v)) => Indexable::Narrow(v),
            NormalValue::NillableFloat64Array(Some(v)) => Indexable::Wide(v),
            // Go's `Similarity` declares the query vector as "Int, Float32 or
            // Float64", so a peer can send an integer one and this must index
            // it rather than refuse it.
            NormalValue::IntArray(v) => Indexable::Integral(v),
            NormalValue::NillableIntArray(Some(v)) => Indexable::Integral(v),
            NormalValue::Null
            | NormalValue::NillableFloat32Array(None)
            | NormalValue::NillableFloat64Array(None)
            | NormalValue::NillableIntArray(None) => return Ok(None),
            other => {
                return Err(Error::InvalidDocument(format!(
                    "index '{}' expects a vector field, got {other:?}",
                    self.desc.name
                )))
            }
        };

        // Dimension agreement is enforced here and nowhere else. The kernels
        // and metrics below are total by design so a graph walk never has to
        // re-check; this is the one place a document can be turned away.
        let declared = self.vector.dimensions as usize;
        if declared != 0 && indexable.len() != declared {
            return Err(Error::InvalidDocument(format!(
                "index '{}' expects {declared} dimensions, got {}",
                self.desc.name,
                indexable.len()
            )));
        }
        if indexable.is_empty() || !indexable.has_direction(self.metric) {
            return Ok(None);
        }
        Ok(Some(indexable))
    }
}

/// A document's vector at whichever width it arrived in. JSON and GraphQL
/// deliver `f64`; an embedding model's output arrives as `f32`. Conversion and
/// metric preparation are deferred to [`Indexable::prepare`] so rejected writes
/// do not allocate before [`VectorIndex::landing`] approves them.
enum Indexable<'v> {
    Narrow(&'v [f32]),
    Wide(&'v [f64]),
    Integral(&'v [i64]),
}

impl Indexable<'_> {
    fn len(&self) -> usize {
        match self {
            Indexable::Narrow(v) => v.len(),
            Indexable::Wide(v) => v.len(),
            Indexable::Integral(v) => v.len(),
        }
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether the metric can rank this vector at all.
    fn has_direction(&self, metric: Metric) -> bool {
        match self {
            Indexable::Narrow(v) => metric.has_direction(v),
            Indexable::Wide(v) => metric.has_direction(v),
            Indexable::Integral(v) => metric.has_direction(v),
        }
    }

    fn prepare(&self, metric: Metric) -> Vec<f32> {
        match self {
            Indexable::Narrow(v) => metric.prepare(v),
            Indexable::Wide(v) => metric.prepare(v),
            Indexable::Integral(v) => metric.prepare(v),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl CollectionIndex for VectorIndex {
    fn description(&self) -> &IndexDescription {
        &self.desc
    }

    /// Every build's graph keys. Its pending log lies outside this prefix, so
    /// [`VectorIndex::remove_page`] rather than the prefix-only default is what
    /// pages through every key.
    fn key_prefix(&self) -> Vec<u8> {
        storage::keys::datastore::vector_index_prefix(self.collection_short_id, self.desc.id)
    }

    async fn save(
        &self,
        txn: &mut dyn ReaderWriter,
        doc_short_id: u64,
        values: &[NormalValue],
    ) -> storage::corekv::Result<()> {
        let indexable = self.vector_of(values).map_err(into_storage)?;
        let Some(indexable) = indexable else {
            return Ok(());
        };
        let id = NodeId(doc_short_id);
        match self.landing(txn, id).await.map_err(into_storage)? {
            Landing::Defer => {
                let entry = PendingEntry {
                    id,
                    op: PendingOp::Upsert,
                    vector: indexable.prepare(self.metric),
                };
                return self.defer(txn, entry).await.map_err(into_storage);
            }
            Landing::Refuse(refusal) => return Err(into_storage(refusal)),
            Landing::Inline => {}
        }
        let vector = indexable.prepare(self.metric);
        self.supersede_pending(txn, id)
            .await
            .map_err(into_storage)?;
        let mut engine = self.engine(txn).await.map_err(into_storage)?;
        engine
            .insert_prepared(id, vector)
            .await
            .map_err(into_storage)?;

        // Once built, the trained/built check is an O(1) aux lookup, so this
        // costs one extra read per write and nothing else. A kind that leaves
        // its build to the background sweep answers false.
        if engine.should_build_inline().await.map_err(into_storage)? {
            engine.build().await.map_err(into_storage)?;
        }
        Ok(())
    }

    /// Re-inserting under the same id replaces the node's vector and rebuilds
    /// its own links. Links pointing *at* it stay valid, since the id is what
    /// they name.
    async fn update(
        &self,
        txn: &mut dyn ReaderWriter,
        doc_short_id: u64,
        _old_values: &[NormalValue],
        new_values: &[NormalValue],
    ) -> storage::corekv::Result<()> {
        // A field that became null leaves a node behind, so the old entry is
        // tombstoned rather than left ranking against a value that is gone.
        if self.vector_of(new_values).map_err(into_storage)?.is_none() {
            return self.delete(txn, doc_short_id, _old_values).await;
        }
        self.save(txn, doc_short_id, new_values).await
    }

    async fn delete(
        &self,
        txn: &mut dyn ReaderWriter,
        doc_short_id: u64,
        values: &[NormalValue],
    ) -> storage::corekv::Result<()> {
        let id = NodeId(doc_short_id);
        // The rule `save` indexes by: a document whose value it would not
        // index (no vector, or one the metric cannot rank, like a zero vector
        // under cosine) is not in the graph. A pending delete of it would only
        // grow the set every search scores, and it is never refused for the
        // pending limit. A value it would refuse may still name a node, so
        // it is deleted.
        let has_vector = !matches!(self.vector_of(values), Ok(None));
        if !has_vector && self.backlog().is_some() {
            return Ok(());
        }
        let landing = if has_vector {
            self.landing(txn, id).await.map_err(into_storage)?
        } else {
            Landing::Inline
        };
        match landing {
            Landing::Defer => {
                let entry = PendingEntry {
                    id,
                    op: PendingOp::Delete,
                    vector: Vec::new(),
                };
                return self.defer(txn, entry).await.map_err(into_storage);
            }
            Landing::Refuse(refusal) => return Err(into_storage(refusal)),
            Landing::Inline => {}
        }
        self.supersede_pending(txn, id)
            .await
            .map_err(into_storage)?;
        self.engine(txn)
            .await
            .map_err(into_storage)?
            .delete(id)
            .await
            .map(|_| ())
            .map_err(into_storage)
    }

    async fn remove_all(&self, txn: &mut dyn ReaderWriter) -> storage::corekv::Result<()> {
        let mut after = None;
        loop {
            let (removed, last) = super::epoch_cleanup::remove_page(
                txn,
                self.collection_short_id,
                self.desc.id,
                after.as_deref(),
                256,
            )
            .await
            .map_err(into_storage)?;
            if removed < 256 {
                return Ok(());
            }
            after = last;
        }
    }

    /// Pages through the build's keys and then its pending log: the default,
    /// which scans [`key_prefix`](CollectionIndex::key_prefix) alone, would
    /// leave every pending entry behind on a drop or reindex.
    async fn remove_page(
        &self,
        txn: &mut dyn ReaderWriter,
        after: Option<&[u8]>,
        limit: usize,
    ) -> storage::corekv::Result<(usize, Option<Vec<u8>>)> {
        super::epoch_cleanup::clear_page(txn, self.collection_short_id, self.desc.id, after, limit)
            .await
            .map_err(into_storage)
    }
}

/// `CollectionIndex` retains its storage error and unprefixed vector detail.
fn into_storage(error: Error) -> storage::corekv::Error {
    match error {
        Error::Storage(inner) => inner,
        refusal @ Error::DeferredVectorPendingLimit { .. } => {
            storage::corekv::Error::VectorPendingLimit(refusal.to_string())
        }
        other => storage::corekv::Error::Other(crate::index::error::detail(&other).to_string()),
    }
}
