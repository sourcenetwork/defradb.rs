//! DiskANN: FreshDiskANN's FreshVamana graph, walked without anything resident
//! but the codebooks.
//!
//! An index answers by exhaustive scan, as [`Flat`] does, until it holds
//! [`TRAIN_THRESHOLD`] vectors. That write trains a product quantizer from a
//! byte-bounded sample and inserts every vector into a Vamana graph.
//!
//! Each node keeps a record of its own code and its neighbours' ids and codes,
//! so one read ranks every edge out of it. Full vectors are read only to
//! re-rank the walk's final candidates. Memory is the codebooks plus one walk,
//! and a walk expands at most a fixed multiple of its candidate list `L`, so
//! it holds `O(L * R)` ids and codes whatever the corpus size.
//!
//! Once trained, an insert stores its node -- an id and a tombstone, the vector
//! being the document's -- and joins a pending set with its code; it writes no
//! graph record and no shared state, so concurrent writers do not conflict. A
//! delete tombstones the node, and walks still pass through
//! any record it has until a merge consolidates it. Searches walk the graph,
//! scan the pending codes, and re-rank both.
//!
//! [`merge`](DiskAnn::merge) is the paper's StreamingMerge, in its three
//! phases: consolidate tombstones (Algorithm 4), insert pending vectors with
//! their back-edges buffered, then patch the buffered back-edges in. The
//! background sweep plans a merge on a snapshot and applies it on its own
//! transaction with point reads and writes only, so a writer appending to the
//! pending set meanwhile does not abort it.
//!
//! With resident codes a record holds ids only, and a node's record is keyed
//! by a cluster: the cluster of the nearest node its walk found that still has
//! room, or a new one it founds. A cluster holds about [`CLUSTER_BYTES`] of
//! records, so the records a walk reads near its target share pages. A node
//! keeps its cluster until a consolidation removes it; edges name ids, so no
//! edge ever changes with a cluster.
//!
//! Unlike the paper the pending set is not an in-memory graph: it lives in the
//! store, which keeps it transactional and durable without a redo log. Every
//! pending write also appends to a commit-ordered log, so searches share an
//! in-memory copy of the set and catch it up from the log rather than scan it
//! (`pending_cache`).
//!
//! ADC ranks by squared distance, which orders cosine only on unit vectors and
//! Euclidean by definition, so the engine refuses only a dot-product metric.
//! The schema accepts cosine alone, as it does for IVF_PQ: Euclidean is sound
//! here but its recall has never been measured.

mod back_edges;
mod build;
mod cache;
pub mod codec;
mod graph;
mod merge;
mod params;
mod pending_cache;
mod reclamation;
mod record;
mod reload;

pub use cache::{CodeCache, Coded, Codes};
pub use codec::State;
pub use merge::{MergeOutcome, MergePlan};
pub use params::{
    DiskAnnParams, CLUSTER_BYTES, CLUSTER_CANDIDATES, CONSOLIDATE_MIN_DELETED, MAX_ALPHA_PERCENT,
    MAX_L, MAX_M, MAX_PLAN_DELETED, MAX_PLAN_PENDING, MAX_R, MERGE_MIN_BATCH, MERGE_TXN_BYTES,
    SLACK_PERCENT, TRAIN_THRESHOLD,
};
pub use pending_cache::{
    Copy, PendingCache, Segment, Tag, ENTRY_OVERHEAD, MAX_PENDING_CACHE_BYTES,
};
pub use reclamation::CodeCaches;
#[cfg(test)]
pub(crate) use reclamation::BUILT as CODE_CACHES_BUILT;
pub use reload::Reload;

use std::sync::Arc;

use codec::{GraphState, Trained};
use params::WRITE_OVERHEAD;

use crate::index::error::{Error, Result};
use crate::index::vector::engine::ann::{Admit, EngineKind, Neighbor, VectorIndexEngine};
use crate::index::vector::engine::flat::Flat;
use crate::index::vector::engine::ivf;
use crate::index::vector::engine::trained_cache::TrainedCache;
use crate::index::vector::quantize::{ProductQuantizer, Quantizer};
use crate::index::vector::store::{NodeId, VectorNodeStore};
use defra_core::vector::Metric;

#[derive(Debug, Clone)]
pub struct DiskAnn<S> {
    staging: Flat<S>,
    metric: Metric,
    params: DiskAnnParams,
    seed: u64,
    /// Fixed once trained. Shared so a write can hold it while borrowing the
    /// store mutably.
    quantizer: TrainedCache<Arc<ProductQuantizer>>,
    /// Where a resident-codes search reads codes, and where every search
    /// finds the copy of the pending list; without it each code is a point
    /// read and the pending list is scanned.
    codes: Option<Arc<CodeCache>>,
    /// Where the quantizer is shared between transactions; without it each
    /// engine reads and rebuilds it from the codebooks.
    shared: Option<Arc<CodeCache>>,
    /// Bytes of the graph's own writes this engine has staged, as the
    /// storage engine will log them (see [`MERGE_TXN_BYTES`]). A merge reads
    /// it to stop before its transaction outgrows what one write may log.
    staged: u64,
    /// What one merge may stage.
    merge_budget: u64,
}

impl<S> DiskAnn<S>
where
    S: VectorNodeStore,
{
    pub fn try_new(store: S, metric: Metric, params: DiskAnnParams, seed: u64) -> Result<Self> {
        params.validate()?;
        if metric != Metric::Cosine && metric != Metric::Euclidean {
            return Err(Error::Other(format!(
                "DISKANN ranks by squared distance, which does not order {metric:?}"
            )));
        }
        Ok(Self {
            staging: Flat::new(store, metric),
            metric,
            params,
            seed,
            quantizer: TrainedCache::new(),
            codes: None,
            shared: None,
            staged: 0,
            merge_budget: MERGE_TXN_BYTES,
        })
    }

    pub fn with_codes(mut self, codes: Arc<CodeCache>) -> Self {
        self.shared = Some(codes.clone());
        self.codes = Some(codes);
        self
    }

    /// Bounds what one merge stages to `bytes`, for a test that cannot write
    /// a gigabyte. A merge always makes some progress, so a budget below one
    /// insert's writes still links one insert a round.
    pub fn with_merge_budget(mut self, bytes: u64) -> Self {
        self.merge_budget = bytes;
        self
    }

    /// Shares the quantizer through `cache` and nothing else: what a write,
    /// which neither walks nor scans, needs of it.
    pub fn with_shared_quantizer(mut self, cache: Arc<CodeCache>) -> Self {
        self.shared = Some(cache);
        self
    }

    pub fn store(&self) -> &S {
        self.staging.store()
    }

    pub fn store_mut(&mut self) -> &mut S {
        self.staging.store_mut()
    }

    /// Whether a node's vector is left out of its stored value because the
    /// document it indexes holds it.
    ///
    /// True for a store that can read documents: once, and only once, the
    /// index is trained, since an untrained index answers by scanning the
    /// nodes and has no document to scan instead.
    fn nodes_hold_no_vector(&self) -> bool {
        self.staging.store().leaves_vectors_out()
    }

    /// Writes a node of the graph. What a trained insert does with its vector:
    /// the node keeps the id and the tombstone, and the vector lives on in the
    /// document.
    async fn write_node(&mut self, id: NodeId, vector: Vec<f32>) -> Result<()> {
        self.store_mut()
            .put_node(crate::index::vector::store::Node {
                id,
                vector,
                layers: Vec::new(),
                deleted: false,
            })
            .await
    }

    pub fn params(&self) -> DiskAnnParams {
        self.params
    }

    /// What training fixed, or `None` while the index is still exact.
    pub(super) async fn trained(&self) -> Result<Option<Trained>> {
        match self.store().get_aux(codec::TRAINED, b"").await? {
            Some(bytes) => codec::decode_trained(&bytes).map(Some),
            None => Ok(None),
        }
    }

    /// The live count an untrained index has recorded, or `None` on a store
    /// written before the count existed.
    pub(super) async fn untrained_live_count(&self) -> Result<Option<i64>> {
        self.store()
            .get_aux_advisory(codec::UNTRAINED_LIVE, b"")
            .await?
            .map(|bytes| codec::decode_untrained_live(&bytes))
            .transpose()
    }

    /// Counts the live nodes by scanning: what initializes the untrained
    /// count on a store that does not have one yet.
    pub(super) async fn scanned_live_count(&self) -> Result<i64> {
        let mut live = 0i64;
        self.store()
            .iterate_nodes(&mut |_| {
                live = live.saturating_add(1);
                Ok(())
            })
            .await?;
        Ok(live)
    }

    async fn put_untrained_live(&mut self, live: i64) -> Result<()> {
        self.store_mut()
            .put_aux(
                codec::UNTRAINED_LIVE,
                b"",
                &codec::encode_untrained_live(live),
            )
            .await
    }

    /// Changes the untrained live count by `delta`. Once initialized, the
    /// update is a blind merge so concurrent writes commute; a store written
    /// before the count existed is initialized with a tracked absence read
    /// and a whole-value put, and concurrent initializers conflict.
    async fn change_untrained_live(&mut self, delta: i64) -> Result<()> {
        if self
            .store()
            .get_aux_advisory(codec::UNTRAINED_LIVE, b"")
            .await?
            .is_some()
        {
            return self
                .store_mut()
                .add_aux_counter(codec::UNTRAINED_LIVE, b"", delta)
                .await;
        }
        // The tracked read records the absent counter so a concurrent
        // initializer conflicts rather than overwriting this scan.
        let _ = self.store().get_aux(codec::UNTRAINED_LIVE, b"").await?;
        // The scan sees this transaction's own node write or tombstone already,
        // so it is the count itself, not a base to adjust by `delta`.
        let live = self.scanned_live_count().await?;
        self.put_untrained_live(live).await
    }

    /// Initializes an absent untrained live count after a replacement, which
    /// does not change the count. An existing counter is left untouched.
    async fn initialize_untrained_live(&mut self) -> Result<()> {
        if self
            .store()
            .get_aux_advisory(codec::UNTRAINED_LIVE, b"")
            .await?
            .is_some()
        {
            return Ok(());
        }
        let _ = self.store().get_aux(codec::UNTRAINED_LIVE, b"").await?;
        let live = self.scanned_live_count().await?;
        self.put_untrained_live(live).await
    }

    pub(super) async fn graph_state(&self) -> Result<GraphState> {
        match self.store().get_aux(codec::GRAPH_STATE, b"").await? {
            Some(bytes) => codec::decode_graph_state(&bytes),
            None => Ok(GraphState::default()),
        }
    }

    pub(super) async fn put_graph_state(&mut self, state: &GraphState) -> Result<()> {
        self.stage_put(codec::GRAPH_STATE, b"", &codec::encode_graph_state(state))
            .await
    }

    /// Stages a put in a graph-owned aux kind and counts it against the
    /// merge budget.
    pub(super) async fn stage_put(&mut self, kind: u8, key: &[u8], value: &[u8]) -> Result<()> {
        self.staged += WRITE_OVERHEAD + (key.len() + value.len()) as u64;
        self.store_mut().put_aux(kind, key, value).await
    }

    /// Stages a delete in a graph-owned aux kind and counts it against the
    /// merge budget.
    pub(super) async fn stage_delete(&mut self, kind: u8, key: &[u8]) -> Result<()> {
        self.staged += WRITE_OVERHEAD + key.len() as u64;
        self.store_mut().delete_aux(kind, key).await
    }

    /// The trained state and the graph's, or `None` while the index is exact.
    pub async fn state(&self) -> Result<Option<State>> {
        match self.trained().await? {
            Some(trained) => Ok(Some(State::new(trained, self.graph_state().await?))),
            None => Ok(None),
        }
    }

    pub(super) async fn quantizer(&self, trained: &Trained) -> Result<Arc<ProductQuantizer>> {
        if let Some(quantizer) = self.quantizer.get() {
            return Ok(quantizer.clone());
        }
        let shared = self.shared.as_ref().zip(trained.training);
        if let Some(quantizer) = shared.and_then(|(cache, training)| cache.quantizer(training)) {
            return Ok(self.quantizer.get_or_init_racy(|| quantizer).clone());
        }
        let mut books = Vec::with_capacity(trained.m as usize);
        for sub in 0..trained.m {
            let bytes = self
                .store()
                .get_aux(codec::CODEBOOK, &sub.to_be_bytes())
                .await?
                .ok_or_else(|| Error::Other(format!("vector index: codebook {sub} is missing")))?;
            books.push(ivf::decode_centroids(&bytes)?);
        }
        let quantizer = Arc::new(ProductQuantizer::from_books(
            trained.dimensions as usize,
            books,
        )?);
        if let Some((cache, training)) = shared {
            quantizer.prepare_encode();
            cache.share_quantizer(training, quantizer.clone());
        }
        Ok(self.quantizer.get_or_init_racy(|| quantizer).clone())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl<S> VectorIndexEngine for DiskAnn<S>
where
    S: VectorNodeStore,
{
    fn kind(&self) -> EngineKind {
        EngineKind::DiskAnn
    }

    fn metric(&self) -> Metric {
        self.metric
    }

    /// Untrained, the vector is stored: it is what training samples and what
    /// keeps the index exact until then. Trained, a store that leaves vectors
    /// out writes the node without one, the document being the copy re-ranking
    /// reads.
    ///
    /// Once trained it joins the pending set with its code: one append to the
    /// pending log. The writes are blind, so an insert reads nothing a merge
    /// writes but the node itself.
    async fn insert_prepared(&mut self, id: NodeId, vector: Vec<f32>) -> Result<()> {
        self.params.validate_dimensions(vector.len())?;
        let Some(trained) = self.trained().await? else {
            // A tracked read: two writers inserting the same id, or one
            // inserting while another deletes it, conflict rather than leave
            // the live count off by one.
            let was_live = self
                .store()
                .get_node_stored(id)
                .await?
                .is_some_and(|node| !node.deleted);
            if was_live {
                self.staging.insert_prepared(id, vector).await?;
                return self.initialize_untrained_live().await;
            }
            self.staging.insert_prepared(id, vector).await?;
            return self.change_untrained_live(1).await;
        };
        if vector.len() != trained.dimensions as usize {
            return Err(crate::index::error::VectorDimensionMismatch {
                indexed: trained.dimensions as usize,
                got: vector.len(),
            }
            .into());
        }
        let pq = self.quantizer(&trained).await?;
        let mut code = vec![0u8; pq.code_len()];
        pq.encode(&vector, &mut code);
        // Trained, the node keeps no copy: the document holds the vector.
        let stored = if self.nodes_hold_no_vector() {
            Vec::new()
        } else {
            vector
        };
        self.write_node(id, stored).await?;
        self.store_mut()
            .delete_aux(codec::DELETED, &codec::record_key(id))
            .await?;
        self.store_mut()
            .append_pending_log(&codec::encode_log_entry(id, &code))
            .await
    }

    /// Tombstones the node: it joins the delete list, and any record it has
    /// stays for walks to pass through until a merge consolidates it.
    ///
    /// A pending insert of it stays in the log: searches and merges read the
    /// vector of every pending candidate, and drop it there.
    ///
    /// The write is blind. Merges rewrite graph records they do not own, so
    /// reading this node's record would let any overlapping merge fail the
    /// delete; a tombstone with no record is dropped by the next consolidation.
    async fn delete(&mut self, id: NodeId) -> Result<bool> {
        if !self.staging.delete(id).await? {
            return Ok(false);
        }
        if self.trained().await?.is_some() {
            self.store_mut()
                .put_aux(codec::DELETED, &codec::record_key(id), b"")
                .await?;
            return Ok(true);
        }
        self.change_untrained_live(-1).await?;
        Ok(true)
    }

    /// Training is due at [`TRAIN_THRESHOLD`] vectors; after that a merge is
    /// due whenever anything is pending or enough tombstones accumulated.
    async fn should_build(&self) -> Result<bool> {
        match self.trained().await? {
            None => self.live_count_at_least(TRAIN_THRESHOLD).await,
            Some(_) => self.merge_due().await,
        }
    }

    /// Only training runs on a write. Deciding a merge reads the pending set,
    /// which every concurrent writer appends to; a write that read it would
    /// conflict with all of them, so merges are left to the background sweep.
    async fn should_build_inline(&self) -> Result<bool> {
        match self.trained().await? {
            None => self.live_count_at_least(TRAIN_THRESHOLD).await,
            Some(_) => Ok(false),
        }
    }

    /// Trains and builds the graph the first time; merges after that.
    async fn build(&mut self) -> Result<()> {
        match self.trained().await? {
            None => self.train_and_build().await,
            Some(_) => {
                let plan = self.merge_plan().await?;
                self.merge(plan).await.map(|_| ())
            }
        }
    }

    async fn search_prepared(
        &self,
        query: &[f32],
        k: usize,
        effort: Option<usize>,
        admit: &dyn Admit,
    ) -> Result<Vec<Neighbor>> {
        match self.trained().await? {
            None => self.staging.search_prepared(query, k, effort, admit).await,
            Some(trained) => self.search_graph(&trained, query, k, effort, admit).await,
        }
    }
}
