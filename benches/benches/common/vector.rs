//! Fixtures shared by the vector benchmarks.

#![allow(dead_code)]

use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::diskann::{DiskAnn, DiskAnnParams};
use db::index::vector::engine::flat::Flat;
use db::index::vector::engine::hnsw::Hnsw;
use db::index::vector::engine::ivf::flat::{IvfFlat, IvfFlatParams};
use db::index::vector::engine::ivf::pq::{IvfPq, IvfPqParams};
use db::index::vector::engine::ssg::{Ssg, SsgParams};
use db::index::vector::params::{Params, DEFAULT_M};
use db::index::vector::store::{MemoryNodeStore, NodeId};
use defra_core::vector::Metric;

pub const SEED: u64 = 0x0BE9_C4A1;

/// Deterministic across machines and releases, which a random-number crate's
/// stream is not.
pub struct Corpus(u64);

impl Corpus {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn gaussian(&mut self) -> f32 {
        let u1 = self.unit().max(f64::MIN_POSITIVE);
        let u2 = self.unit();
        ((-2.0 * u1.ln()).sqrt() * (core::f64::consts::TAU * u2).cos()) as f32
    }

    pub fn vector(&mut self, dimensions: usize) -> Vec<f32> {
        (0..dimensions)
            .map(|_| (self.unit() * 2.0 - 1.0) as f32)
            .collect()
    }

    pub fn vectors(&mut self, count: usize, dimensions: usize) -> Vec<Vec<f32>> {
        (0..count).map(|_| self.vector(dimensions)).collect()
    }

    /// Clustered, which is the shape a real embedding corpus has. Uniform
    /// vectors in high dimensions are all near-orthogonal and make every index
    /// look the same.
    pub fn clustered(
        &mut self,
        count: usize,
        dimensions: usize,
        clusters: usize,
        spread: f32,
    ) -> Vec<Vec<f32>> {
        let centers: Vec<Vec<f32>> = (0..clusters).map(|_| self.vector(dimensions)).collect();
        (0..count)
            .map(|i| {
                let center = &centers[i % clusters];
                (0..dimensions)
                    .map(|j| center[j] + self.gaussian() * spread)
                    .collect()
            })
            .collect()
    }
}

/// Every kind, behind the one trait they all implement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Flat,
    Hnsw,
    IvfPq,
    IvfFlat,
    Ssg,
    DiskAnn,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Flat => "flat",
            Kind::Hnsw => "hnsw",
            Kind::IvfPq => "ivfpq",
            Kind::IvfFlat => "ivfflat",
            Kind::Ssg => "ssg",
            Kind::DiskAnn => "diskann",
        }
    }

    /// The kinds that build a structure after the fact, and therefore have a
    /// second state to measure.
    pub fn is_batch_built(self) -> bool {
        matches!(
            self,
            Kind::IvfPq | Kind::IvfFlat | Kind::Ssg | Kind::DiskAnn
        )
    }

    /// The kinds whose built state takes writes into a pending set that a
    /// later merge folds in, and therefore have a merge to measure.
    pub fn merges_pending(self) -> bool {
        matches!(self, Kind::DiskAnn)
    }
}

pub const ALL_KINDS: [Kind; 6] = [
    Kind::Flat,
    Kind::Hnsw,
    Kind::IvfPq,
    Kind::IvfFlat,
    Kind::Ssg,
    Kind::DiskAnn,
];

#[derive(Clone)]
pub enum Index {
    Flat(Flat<MemoryNodeStore>),
    Hnsw(Hnsw<MemoryNodeStore>),
    IvfPq(IvfPq<MemoryNodeStore>),
    IvfFlat(IvfFlat<MemoryNodeStore>),
    Ssg(Ssg<MemoryNodeStore>),
    DiskAnn(DiskAnn<MemoryNodeStore>),
}

macro_rules! on_index {
    ($self:ident, $index:ident => $call:expr) => {
        match $self {
            Index::Flat($index) => $call,
            Index::Hnsw($index) => $call,
            Index::IvfPq($index) => $call,
            Index::IvfFlat($index) => $call,
            Index::Ssg($index) => $call,
            Index::DiskAnn($index) => $call,
        }
    };
}

impl Index {
    pub fn new(kind: Kind) -> Self {
        Self::with_metric(kind, Metric::Cosine)
    }

    /// SIFT's published ground truth is Euclidean, so a benchmark measured
    /// against it must rank the same way or an exact scan does not score 1.0.
    pub fn with_metric(kind: Kind, metric: Metric) -> Self {
        let store = MemoryNodeStore::new();
        match kind {
            Kind::Flat => Index::Flat(Flat::new(store, metric)),
            Kind::Hnsw => Index::Hnsw(Hnsw::new(store, metric, Params::new(DEFAULT_M), SEED)),
            Kind::IvfPq => Index::IvfPq(
                IvfPq::try_new(
                    store,
                    metric,
                    // nlist derived as 4*sqrt(N): a hardcoded small nlist
                    // makes nprobe probe a large fraction of the corpus, which
                    // measures a misconfigured index rather than the kind.
                    IvfPqParams::default(),
                    SEED,
                )
                .expect("cosine is rankable by squared distance"),
            ),
            Kind::IvfFlat => Index::IvfFlat(
                IvfFlat::try_new(store, metric, IvfFlatParams::default(), SEED)
                    .expect("cosine or euclidean partitions soundly"),
            ),
            Kind::Ssg => Index::Ssg(
                Ssg::try_new(
                    store,
                    metric,
                    Params::new(DEFAULT_M),
                    SsgParams::default(),
                    SEED,
                )
                .expect("valid SSG parameters"),
            ),
            Kind::DiskAnn => Index::DiskAnn(
                DiskAnn::try_new(store, metric, DiskAnnParams::default(), SEED)
                    .expect("cosine or euclidean is rankable by squared distance"),
            ),
        }
    }

    pub async fn insert(&mut self, id: NodeId, vector: &[f32]) {
        on_index!(self, index => index.insert(id, vector).await.expect("insert"));
    }

    pub async fn delete(&mut self, id: NodeId) -> bool {
        on_index!(self, index => index.delete(id).await.expect("delete"))
    }

    pub async fn search(&self, query: &[f32], k: usize) -> usize {
        on_index!(self, index => index.search(query, k, None).await.expect("search").len())
    }

    pub async fn search_ids(&self, query: &[f32], k: usize) -> Vec<u64> {
        on_index!(self, index => index
            .search(query, k, None)
            .await
            .expect("search")
            .into_iter()
            .map(|n| n.id.0)
            .collect())
    }

    /// Builds the structure a batch-built kind answers from. A no-op for the
    /// kinds that have none, so a caller can treat every kind alike.
    pub async fn build(&mut self) {
        match self {
            Index::IvfPq(index) => {
                index.build().await.expect("ivf-pq build");
            }
            Index::IvfFlat(index) => {
                index.build().await.expect("ivf_flat build");
            }
            Index::Ssg(index) => {
                index.build().await.expect("ssg build");
            }
            // Trains and builds the graph the first time; merges whatever is
            // pending after that.
            Index::DiskAnn(index) => {
                index.build().await.expect("diskann build");
            }
            _ => {}
        }
    }

    pub async fn filled(kind: Kind, vectors: &[Vec<f32>], built: bool) -> Self {
        Self::filled_with(kind, Metric::Cosine, vectors, built).await
    }

    pub async fn filled_with(
        kind: Kind,
        metric: Metric,
        vectors: &[Vec<f32>],
        built: bool,
    ) -> Self {
        let mut index = Index::with_metric(kind, metric);
        for (i, vector) in vectors.iter().enumerate() {
            index.insert(NodeId(i as u64 + 1), vector).await;
        }
        if built {
            index.build().await;
        }
        index
    }
}

/// A trained IVF-PQ index behind `VectorIndex`, the path a collection takes.
/// Every call there builds a fresh engine that decodes the codebooks again,
/// which an `Index` held across iterations never does.
pub async fn trained_ivfpq(
    dimensions: usize,
) -> (
    storage::RegolithStore,
    db::index::vector::index::VectorIndex,
) {
    use storage::corekv::Store;
    use storage::index::CollectionIndex;

    const NLIST: u32 = 64;
    let description = schema::IndexDescription {
        name: "by_embedding".to_string(),
        id: 1,
        fields: vec![schema::IndexedFieldDescription {
            name: "embedding".to_string(),
            descending: false,
        }],
        unique: false,
        kind: None,
        auto_generated: false,
    }
    .as_vector(schema::VectorIndexDescription {
        algorithm: schema::VectorAlgorithm::IvfPq,
        metric: schema::DistanceMetric::Cosine,
        dimensions: dimensions as u32,
        hnsw: None,
        ivfpq: Some(schema::IvfPqParams {
            nlist: NLIST,
            nprobe: 8,
            ..schema::IvfPqParams::default()
        }),
        ivfflat: None,
        ssg: None,
        diskann: None,
        maintenance: schema::VectorIndexMaintenance::Sync,
        deferred: None,
    });
    let store = storage::RegolithStore::in_memory().expect("an in-memory store");
    let index =
        db::index::vector::index::VectorIndex::try_new(41, description).expect("a vector index");
    let mut corpus = Corpus::new(SEED ^ 0x1F9);
    let mut txn = store.new_txn(false).await.expect("a transaction");
    let train = IvfPqParams {
        nlist: NLIST,
        ..IvfPqParams::default()
    }
    .resolved_train_threshold();
    for id in 1..=train {
        let value = vec![document::NormalValue::Float32Array(
            corpus.vector(dimensions),
        )];
        index.save(&mut txn, id, &value).await.expect("save");
    }
    index.build_if_needed(&mut txn).await.expect("build");
    txn.commit().await.expect("commit");
    (store, index)
}

/// An HNSW index behind `VectorIndex` on a regolith store, filled with
/// `count` clustered vectors: the path a routed similarity query takes.
pub async fn filled_hnsw(
    dimensions: usize,
    count: usize,
) -> (
    storage::RegolithStore,
    db::index::vector::index::VectorIndex,
) {
    use storage::corekv::Store;
    use storage::index::CollectionIndex;

    let description = schema::IndexDescription {
        name: "by_embedding".to_string(),
        id: 1,
        fields: vec![schema::IndexedFieldDescription {
            name: "embedding".to_string(),
            descending: false,
        }],
        unique: false,
        kind: None,
        auto_generated: false,
    }
    .as_vector(schema::VectorIndexDescription {
        algorithm: schema::VectorAlgorithm::Hnsw,
        metric: schema::DistanceMetric::Cosine,
        dimensions: dimensions as u32,
        hnsw: None,
        ivfpq: None,
        ivfflat: None,
        ssg: None,
        diskann: None,
        maintenance: schema::VectorIndexMaintenance::Sync,
        deferred: None,
    });
    let store = storage::RegolithStore::in_memory().expect("an in-memory store");
    let index =
        db::index::vector::index::VectorIndex::try_new(42, description).expect("a vector index");
    let vectors = Corpus::new(SEED ^ 0x2A1).clustered(count, dimensions, 20, 0.25);
    let mut txn = store.new_txn(false).await.expect("a transaction");
    for (id, vector) in vectors.into_iter().enumerate() {
        let value = vec![document::NormalValue::Float32Array(vector)];
        index
            .save(&mut txn, id as u64 + 1, &value)
            .await
            .expect("save");
    }
    txn.commit().await.expect("commit");
    (store, index)
}
