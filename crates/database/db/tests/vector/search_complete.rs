//! A search says whether its hits are every document the index holds: coming
//! up short is no proof, since a probe or a walk can miss a node.

use db::index::vector::index::{Counted, VectorIndex};
use db::index::vector::store::{KvNodeStore, Node, NodeId, VectorNodeStore};
use document::NormalValue;
use schema::{
    DiskAnnParams, DistanceMetric, HnswParams, IndexDescription, IndexedFieldDescription,
    IvfFlatParams, IvfPqParams, SsgParams, VectorAlgorithm, VectorIndexDescription,
};
use storage::corekv::{Store, Txn};
use storage::index::CollectionIndex;
use storage::RegolithStore;

const COLLECTION: u32 = 36;
const INDEX_ID: u32 = 26;
const DIMENSIONS: u32 = 8;

const ALGORITHMS: [VectorAlgorithm; 6] = [
    VectorAlgorithm::Hnsw,
    VectorAlgorithm::Flat,
    VectorAlgorithm::IvfPq,
    VectorAlgorithm::IvfFlat,
    VectorAlgorithm::Ssg,
    VectorAlgorithm::DiskAnn,
];

/// An index of two lists, of which a search probes `nprobe`.
fn index(algorithm: VectorAlgorithm, nprobe: u32) -> VectorIndex {
    let description = IndexDescription {
        name: "by_embedding".to_string(),
        id: INDEX_ID,
        fields: vec![IndexedFieldDescription {
            name: "embedding".to_string(),
            descending: false,
        }],
        unique: false,
        kind: None,
        auto_generated: false,
    }
    .as_vector(VectorIndexDescription {
        algorithm,
        metric: DistanceMetric::Cosine,
        dimensions: DIMENSIONS,
        hnsw: Some(HnswParams::default()),
        ivfpq: Some(IvfPqParams {
            nlist: 2,
            nprobe,
            m: 4,
            ..IvfPqParams::default()
        }),
        ivfflat: Some(IvfFlatParams {
            nlist: 2,
            nprobe,
            ..IvfFlatParams::default()
        }),
        ssg: Some(SsgParams::default()),
        diskann: Some(DiskAnnParams::default()),
    });
    VectorIndex::try_new(COLLECTION, description).unwrap()
}

/// A vector near the axis `cluster`.
fn near(cluster: usize, i: usize) -> Vec<f64> {
    let mut vector = vec![0.0; DIMENSIONS as usize];
    vector[cluster] = 1.0;
    vector[2 + i % 6] = 0.01 * (1 + i / 6) as f64;
    vector
}

struct Corpus {
    store: RegolithStore,
    index: VectorIndex,
}

impl Corpus {
    /// `each` vectors near the first axis and as many near the second.
    async fn new(algorithm: VectorAlgorithm, nprobe: u32, each: usize) -> Self {
        let corpus = Self {
            store: RegolithStore::in_memory().unwrap(),
            index: index(algorithm, nprobe),
        };
        let mut txn = corpus.txn().await;
        for i in 0..each * 2 {
            let vector = NormalValue::Float64Array(near(i % 2, i));
            corpus
                .index
                .save(&mut txn, i as u64 + 1, &[vector])
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();
        corpus
    }

    async fn txn(&self) -> Box<dyn Txn> {
        self.store.new_txn(false).await.unwrap()
    }

    async fn search(&self, k: usize) -> Counted {
        let mut txn = self.txn().await;
        self.index
            .search_counted(&mut txn, &near(0, 0), k, None)
            .await
            .unwrap()
    }
}

#[test]
fn a_short_answer_that_is_everything_is_complete() {
    workers::block_on(async {
        for algorithm in ALGORITHMS {
            let corpus = Corpus::new(algorithm, 1, 5).await;
            let found = corpus.search(20).await;
            assert_eq!(found.hits.len(), 10, "{algorithm:?}");
            assert!(found.complete, "{algorithm:?}");
        }
    })
    .unwrap()
}

#[test]
fn a_full_answer_is_not_known_to_be_everything() {
    workers::block_on(async {
        for algorithm in ALGORITHMS {
            let corpus = Corpus::new(algorithm, 1, 5).await;
            assert!(!corpus.search(5).await.complete, "{algorithm:?}");
            assert!(!corpus.search(10).await.complete, "{algorithm:?}");
        }
    })
    .unwrap()
}

#[test]
fn a_deleted_document_is_not_one_the_index_holds() {
    workers::block_on(async {
        for algorithm in ALGORITHMS {
            let corpus = Corpus::new(algorithm, 1, 5).await;
            let mut txn = corpus.txn().await;
            let vector = NormalValue::Float64Array(near(0, 0));
            corpus.index.delete(&mut txn, 1, &[vector]).await.unwrap();
            txn.commit().await.unwrap();

            let found = corpus.search(20).await;
            assert_eq!(found.hits.len(), 9, "{algorithm:?}");
            assert!(found.complete, "{algorithm:?}");
        }
    })
    .unwrap()
}

#[test]
fn a_trained_list_index_that_probes_some_lists_is_not_complete() {
    workers::block_on(async {
        for algorithm in [VectorAlgorithm::IvfFlat, VectorAlgorithm::IvfPq] {
            let some = Corpus::new(algorithm, 1, 50).await.search(200).await;
            assert_eq!(some.hits.len(), 50, "{algorithm:?}: one list of two");
            assert!(!some.complete, "{algorithm:?}");

            let all = Corpus::new(algorithm, 2, 50).await.search(200).await;
            assert_eq!(all.hits.len(), 100, "{algorithm:?}: both lists");
            assert!(all.complete, "{algorithm:?}");
        }
    })
    .unwrap()
}

#[test]
fn a_walk_that_cannot_reach_a_node_is_not_complete() {
    workers::block_on(async {
        let corpus = Corpus::new(VectorAlgorithm::Hnsw, 1, 5).await;
        let mut txn = corpus.txn().await;
        // Stored, with no link to or from it.
        KvNodeStore::new(&mut txn, COLLECTION, INDEX_ID, 0)
            .put_node(Node::new(NodeId(99), vec![1.0; DIMENSIONS as usize], 0))
            .await
            .unwrap();
        txn.commit().await.unwrap();

        let found = corpus.search(20).await;
        assert_eq!(found.hits.len(), 10);
        assert!(!found.complete);
    })
    .unwrap()
}
