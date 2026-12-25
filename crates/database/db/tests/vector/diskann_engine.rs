//! DiskANN: exact until trained, then a FreshVamana graph walked by codes.
//!
//! Recall thresholds hold for the synthetic clustered corpus below; like the
//! IVF-PQ gate, they catch regressions rather than predict a real corpus.

use rapidhash::RapidHashSet;

use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::diskann::codec;
use db::index::vector::engine::diskann::{DiskAnn, DiskAnnParams, TRAIN_THRESHOLD};
use db::index::vector::engine::flat::Flat;
use db::index::vector::store::{KvNodeStore, MemoryNodeStore, Node, NodeId, VectorNodeStore};
use db::{DbDocMutator, DB};
use defra_core::vector::Metric;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use storage::corekv::{Key, Store};
use storage::keys::datastore::VectorAuxKey;
use storage::RegolithStore;

pub const SEED: u64 = 0x0D15_CA11;
pub const DIMENSIONS: usize = 16;
pub const K: usize = 10;
const QUERIES: usize = 20;
pub const CORPUS: usize = TRAIN_THRESHOLD as usize + 200;

pub fn params() -> DiskAnnParams {
    DiskAnnParams {
        r: 24,
        l_build: 64,
        l_search: 64,
        m: 8,
        ..DiskAnnParams::default()
    }
}

pub fn index() -> DiskAnn<MemoryNodeStore> {
    DiskAnn::try_new(MemoryNodeStore::new(), Metric::Cosine, params(), SEED).unwrap()
}

pub fn corpus() -> (Vec<Vec<f32>>, Vec<Vec<f32>>) {
    let mut corpus = crate::support::Corpus::new(SEED);
    let vectors = corpus.clustered(CORPUS, DIMENSIONS, 12, 0.3);
    let queries = corpus.clustered(QUERIES, DIMENSIONS, 12, 0.3);
    (vectors, queries)
}

pub async fn built(vectors: &[Vec<f32>]) -> DiskAnn<MemoryNodeStore> {
    let mut index = index();
    for (i, vector) in vectors.iter().enumerate() {
        index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
    }
    assert!(index.should_build().await.unwrap());
    index.build().await.unwrap();
    index
}

/// recall@K of `index` against an exact scan over the `live` vectors.
pub async fn recall(
    index: &DiskAnn<MemoryNodeStore>,
    vectors: &[Vec<f32>],
    live: &RapidHashSet<u64>,
    queries: &[Vec<f32>],
) -> f64 {
    let mut flat = Flat::new(MemoryNodeStore::new(), Metric::Cosine);
    for (i, vector) in vectors.iter().enumerate() {
        if live.contains(&(i as u64 + 1)) {
            flat.insert(NodeId(i as u64 + 1), vector).await.unwrap();
        }
    }
    let (mut hit, mut total) = (0, 0);
    for query in queries {
        let want: Vec<NodeId> = flat
            .search(query.as_slice(), K, None)
            .await
            .unwrap()
            .into_iter()
            .map(|n| n.id)
            .collect();
        let got = index.search(query.as_slice(), K, None).await.unwrap();
        hit += got.iter().filter(|n| want.contains(&n.id)).count();
        total += want.len();
    }
    hit as f64 / total as f64
}

pub fn all(count: usize) -> RapidHashSet<u64> {
    (1..=count as u64).collect()
}

#[test]
fn an_untrained_index_is_exact() {
    workers::block_on(async {
        let (vectors, queries) = corpus();
        let small = &vectors[..200];
        let mut index = index();
        for (i, vector) in small.iter().enumerate() {
            index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
        }
        assert!(!index.should_build().await.unwrap());
        assert!(index.state().await.unwrap().is_none());
        assert_eq!(
            recall(&index, small, &all(small.len()), &queries).await,
            1.0
        );
    })
    .unwrap()
}

#[test]
fn an_untrained_index_checks_the_threshold_without_rescanning() {
    workers::block_on(async {
        let mut corpus = crate::support::Corpus::new(SEED);
        let vectors = corpus.vectors(TRAIN_THRESHOLD as usize, DIMENSIONS);
        let store = Counting::new(MemoryNodeStore::new());
        let mut index = DiskAnn::try_new(store, Metric::Cosine, params(), SEED).unwrap();
        for (i, vector) in vectors.iter().enumerate() {
            index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
            let due = index.should_build_inline().await.unwrap();
            assert_eq!(
                due,
                i as u64 + 1 == TRAIN_THRESHOLD,
                "training is due at exactly the threshold, after {} inserts",
                i + 1
            );
        }
        assert!(index.should_build_inline().await.unwrap());
        index.insert(NodeId(1), &vectors[0]).await.unwrap();
        assert!(
            index.should_build_inline().await.unwrap(),
            "replacing a live vector does not change the live count"
        );
        assert!(index.delete(NodeId(1)).await.unwrap());
        assert!(
            !index.should_build_inline().await.unwrap(),
            "deleting one live vector takes the count below the threshold"
        );
        index.insert(NodeId(1), &vectors[0]).await.unwrap();
        assert!(
            index.should_build_inline().await.unwrap(),
            "inserting a new live id reaches the threshold again"
        );
        let visits = index.store().node_visits();
        let scans = index.store().node_scans();
        // One scan initializes the absent count, and each at/above-threshold
        // check confirms the advisory count with a bounded scan: the insert
        // loop's threshold check and its direct assertion, the replacement
        // check, and the reinsert check. Every write below the threshold stays
        // a point read.
        assert!(
            scans <= 5,
            "untrained writes scanned nodes {scans} times over {TRAIN_THRESHOLD} inserts"
        );
        assert!(
            visits <= 4 * TRAIN_THRESHOLD as usize + 1,
            "untrained threshold checks visited {visits} nodes over {TRAIN_THRESHOLD} inserts; \
             writes below the threshold must check it in O(1)"
        );
    })
    .unwrap();
}

#[test]
fn a_store_without_a_live_count_initializes_it_from_its_nodes() {
    workers::block_on(async {
        let live = TRAIN_THRESHOLD as usize - 1;
        let mut corpus = crate::support::Corpus::new(SEED);
        let vectors = corpus.vectors(live, DIMENSIONS);
        let mut inner = MemoryNodeStore::new();
        for (i, vector) in vectors[..live].iter().enumerate() {
            inner
                .put_node(db::index::vector::store::Node {
                    id: NodeId(i as u64 + 1),
                    vector: vector.clone(),
                    layers: Vec::new(),
                    deleted: false,
                })
                .await
                .unwrap();
        }
        inner
            .put_node(db::index::vector::store::Node {
                id: NodeId(1_000_000),
                vector: Vec::new(),
                layers: Vec::new(),
                deleted: true,
            })
            .await
            .unwrap();

        let mut index = DiskAnn::try_new(inner, Metric::Cosine, params(), SEED).unwrap();
        assert!(
            !index.should_build_inline().await.unwrap(),
            "legacy live nodes below the threshold are counted"
        );
        let fresh = crate::support::Corpus::new(0x1E6A).vector(DIMENSIONS);
        index.insert(NodeId(live as u64 + 1), &fresh).await.unwrap();
        assert!(
            index.should_build_inline().await.unwrap(),
            "the legacy count plus one reaches the threshold"
        );
        assert!(index.delete(NodeId(live as u64 + 1)).await.unwrap());
        assert!(
            !index.should_build_inline().await.unwrap(),
            "deleting the new node takes the initialized count back below"
        );
    })
    .unwrap();
}

/// A paged reindex clear removes node keys before the counter key. A writer
/// that commits during that window sees a count above the real live set; it
/// must confirm the positive count by scanning and must not train early.
#[test]
fn a_paged_clear_does_not_make_training_due_below_the_threshold() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let mut corpus = crate::support::Corpus::new(SEED);
        let live = TRAIN_THRESHOLD as usize - 24;
        {
            let mut txn = store.new_txn(false).await.unwrap();
            let mut kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
            for i in 0..live {
                kv.put_node(Node {
                    id: NodeId(i as u64 + 1),
                    vector: corpus.vector(DIMENSIONS),
                    layers: Vec::new(),
                    deleted: false,
                })
                .await
                .unwrap();
            }
            kv.put_aux(
                codec::UNTRAINED_LIVE,
                b"",
                &codec::encode_untrained_live(live as i64),
            )
            .await
            .unwrap();
            txn.commit().await.unwrap();
        }
        {
            let mut txn = store.new_txn(false).await.unwrap();
            let mut kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
            let (removed, _) = kv.remove_page(None, 256).await.unwrap();
            assert_eq!(removed, 256, "one page removes 256 node keys");
            txn.commit().await.unwrap();
        }
        let remaining = live - 256;
        assert_eq!(
            counter(&store, KV_COLLECTION, KV_INDEX).await,
            Some(live as i64),
            "the counter key sorts after every node key and is still stale"
        );
        let mut live_nodes = 0;
        {
            let mut txn = store.new_txn(true).await.unwrap();
            let kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
            kv.iterate_nodes(&mut |_| {
                live_nodes += 1;
                Ok(())
            })
            .await
            .unwrap();
            txn.discard();
        }
        assert_eq!(live_nodes, remaining);

        let mut txn = store.new_txn(false).await.unwrap();
        let kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
        let mut index = DiskAnn::try_new(kv, Metric::Cosine, params(), SEED).unwrap();
        for id in (live as u64 + 1)..=TRAIN_THRESHOLD {
            index
                .insert(NodeId(id), &corpus.vector(DIMENSIONS))
                .await
                .unwrap();
            assert!(
                !index.should_build_inline().await.unwrap(),
                "training became due at id {id} with only {} live nodes",
                remaining + (id - live as u64) as usize
            );
            assert!(index.state().await.unwrap().is_none());
        }
        txn.commit().await.unwrap();
    })
    .unwrap();
}

/// A page boundary between the trained marker (`t`) and the counter (`u`)
/// leaves no trained state while the counter still names the removed vectors.
/// The confirmation scan must make the index remain exact, not train from
/// leftovers on the next write.
#[test]
fn a_paged_clear_between_trained_state_and_counter_does_not_retrain_from_leftovers() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let mut corpus = crate::support::Corpus::new(SEED);
        let live = TRAIN_THRESHOLD as usize;
        {
            let mut txn = store.new_txn(false).await.unwrap();
            let mut kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
            for i in 0..live {
                kv.put_node(Node {
                    id: NodeId(i as u64 + 1),
                    vector: corpus.vector(DIMENSIONS),
                    layers: Vec::new(),
                    deleted: false,
                })
                .await
                .unwrap();
            }
            kv.put_aux(
                codec::TRAINED,
                b"",
                &codec::encode_trained(&codec::Trained {
                    dimensions: DIMENSIONS as u32,
                    m: 8,
                    training: Some(7),
                }),
            )
            .await
            .unwrap();
            kv.put_aux(
                codec::UNTRAINED_LIVE,
                b"",
                &codec::encode_untrained_live(live as i64),
            )
            .await
            .unwrap();
            txn.commit().await.unwrap();
        }
        {
            let mut txn = store.new_txn(false).await.unwrap();
            let mut kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
            // 1024 nodes + trained marker; the counter sorts after the marker.
            let (removed, _) = kv.remove_page(None, live + 1).await.unwrap();
            assert_eq!(removed, live + 1, "the page stops between t and u");
            txn.commit().await.unwrap();
        }
        assert_eq!(
            counter(&store, KV_COLLECTION, KV_INDEX).await,
            Some(live as i64)
        );

        let mut txn = store.new_txn(false).await.unwrap();
        let kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
        assert!(kv.get_aux(codec::TRAINED, b"").await.unwrap().is_none());
        assert!(kv.get_aux(codec::GRAPH_STATE, b"").await.unwrap().is_none());
        let mut nodes = 0;
        kv.iterate_nodes(&mut |_| {
            nodes += 1;
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(
            nodes, 0,
            "the clear page removed every node before the marker"
        );
        drop(kv);

        let kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
        let mut index = DiskAnn::try_new(kv, Metric::Cosine, params(), SEED).unwrap();
        assert!(
            !index.should_build_inline().await.unwrap(),
            "a stale count at the threshold must not make training due with no live nodes"
        );
        index
            .insert(
                NodeId(10_001),
                &crate::support::Corpus::new(0xBEEF).vector(DIMENSIONS),
            )
            .await
            .unwrap();
        assert!(
            !index.should_build_inline().await.unwrap(),
            "after one insert only one live vector exists"
        );
        assert!(index.state().await.unwrap().is_none());
        drop(index);
        txn.commit().await.unwrap();
    })
    .unwrap();
}

#[test]
fn seeded_kv_same_id_inserts_conflict_and_keep_one_live_vector() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        seed_counter(&store, KV_COLLECTION, KV_INDEX).await;
        let mut a = store.new_txn(false).await.unwrap();
        let mut b = store.new_txn(false).await.unwrap();
        for txn in [&mut a, &mut b] {
            let kv = KvNodeStore::new(txn, KV_COLLECTION, KV_INDEX, 0);
            let mut index = DiskAnn::try_new(kv, Metric::Cosine, params(), SEED).unwrap();
            index
                .insert(
                    NodeId(1),
                    &crate::support::Corpus::new(1).vector(DIMENSIONS),
                )
                .await
                .unwrap();
        }
        a.commit().await.unwrap();
        assert!(
            b.commit().await.is_err(),
            "two inserts of one id must conflict"
        );
        assert_eq!(counter(&store, KV_COLLECTION, KV_INDEX).await, Some(1));
    })
    .unwrap();
}

#[test]
fn seeded_kv_same_id_insert_and_delete_conflict_and_keep_count_correct() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        seed_counter(&store, KV_COLLECTION, KV_INDEX).await;
        let vector = crate::support::Corpus::new(1).vector(DIMENSIONS);
        {
            let mut txn = store.new_txn(false).await.unwrap();
            let kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
            DiskAnn::try_new(kv, Metric::Cosine, params(), SEED)
                .unwrap()
                .insert(NodeId(1), &vector)
                .await
                .unwrap();
            txn.commit().await.unwrap();
        }
        let mut insert = store.new_txn(false).await.unwrap();
        let mut delete = store.new_txn(false).await.unwrap();
        let replacement = crate::support::Corpus::new(9).vector(DIMENSIONS);
        {
            let kv = KvNodeStore::new(&mut insert, KV_COLLECTION, KV_INDEX, 0);
            DiskAnn::try_new(kv, Metric::Cosine, params(), SEED)
                .unwrap()
                .insert(NodeId(1), &replacement)
                .await
                .unwrap();
        }
        {
            let kv = KvNodeStore::new(&mut delete, KV_COLLECTION, KV_INDEX, 0);
            assert!(DiskAnn::try_new(kv, Metric::Cosine, params(), SEED)
                .unwrap()
                .delete(NodeId(1))
                .await
                .unwrap());
        }
        insert.commit().await.unwrap();
        assert!(
            delete.commit().await.is_err(),
            "delete must conflict with replacement"
        );
        assert_eq!(counter(&store, KV_COLLECTION, KV_INDEX).await, Some(1));
    })
    .unwrap();
}

async fn seed_counter(store: &RegolithStore, short_id: u32, index_id: u32) {
    let mut txn = store.new_txn(false).await.unwrap();
    let key = VectorAuxKey::new(short_id, index_id, 0, codec::UNTRAINED_LIVE, b"").bytes();
    txn.merge(&key, &storage::merge::counter_i64(0))
        .await
        .unwrap();
    txn.commit().await.unwrap();
}

async fn counter(store: &RegolithStore, short_id: u32, index_id: u32) -> Option<i64> {
    let mut txn = store.new_txn(true).await.unwrap();
    let kv = KvNodeStore::new(&mut txn, short_id, index_id, 0);
    kv.get_aux(codec::UNTRAINED_LIVE, b"")
        .await
        .unwrap()
        .map(|bytes| codec::decode_untrained_live(&bytes).unwrap())
}

const KV_COLLECTION: u32 = 21;
const KV_INDEX: u32 = 3;

#[test]
fn a_freshly_created_diskann_index_lets_concurrent_documents_commit() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = std::sync::Arc::new(DB::new(store.clone()).unwrap());
        let sdl = format!(
            "type Note {{ embedding: [Float32!] @index(vector: {{dimensions: {DIMENSIONS}, diskann: {{m: 2}}}}) }}"
        );
        db.add_collection(&defra_core::RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let collection = db.require_collection("Note").unwrap();
        let short_id = collection.resolved_root_id();
        let index_id = collection.get_indexes()[0].id;
        let one = DbDocMutator::new(db.clone(), db.new_txn(false).await.unwrap());
        let two = DbDocMutator::new(db.clone(), db.new_txn(false).await.unwrap());
        for (mutator, seed) in [(&one, 1u64), (&two, 2)] {
            let mut doc = Document::new(collection.schema_arc());
            doc.set(
                "embedding",
                NormalValue::Float32Array(
                    crate::support::Corpus::new(seed).vector(DIMENSIONS),
                ),
            )
            .unwrap();
            mutator.create("Note", doc).await.unwrap();
        }
        two.take_txn().await.unwrap().commit().await.unwrap();
        one.take_txn()
            .await
            .unwrap()
            .commit()
            .await
            .expect("a concurrent first document write commits too");
        let read = db.new_txn(true).await.unwrap();
        let mut datastore = read.datastore().unwrap();
        let kv = KvNodeStore::new(&mut datastore, short_id, index_id, 0);
        let stored = kv
            .get_aux(codec::UNTRAINED_LIVE, b"")
            .await
            .unwrap()
            .map(|bytes| codec::decode_untrained_live(&bytes).unwrap());
        drop(kv);
        drop(datastore);
        read.discard().unwrap();
        assert_eq!(stored, Some(2));
    })
    .unwrap();
}

#[test]
fn seeded_kv_index_lets_concurrent_first_inserts_both_commit() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        seed_counter(&store, KV_COLLECTION, KV_INDEX).await;
        let mut a = store.new_txn(false).await.unwrap();
        let mut b = store.new_txn(false).await.unwrap();
        for (txn, id) in [(&mut a, 1), (&mut b, 2)] {
            let kv = KvNodeStore::new(txn, KV_COLLECTION, KV_INDEX, 0);
            let mut index = DiskAnn::try_new(kv, Metric::Cosine, params(), SEED).unwrap();
            let vector = crate::support::Corpus::new(id).vector(DIMENSIONS);
            index.insert(NodeId(id), &vector).await.unwrap();
        }
        a.commit().await.unwrap();
        b.commit()
            .await
            .expect("a concurrent seeded insert commits too");
        assert_eq!(counter(&store, KV_COLLECTION, KV_INDEX).await, Some(2));
    })
    .unwrap();
}

#[test]
fn seeded_kv_insert_and_delete_commute() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        seed_counter(&store, KV_COLLECTION, KV_INDEX).await;
        let vector = crate::support::Corpus::new(1).vector(DIMENSIONS);
        {
            let mut seed = store.new_txn(false).await.unwrap();
            let kv = KvNodeStore::new(&mut seed, KV_COLLECTION, KV_INDEX, 0);
            DiskAnn::try_new(kv, Metric::Cosine, params(), SEED)
                .unwrap()
                .insert(NodeId(1), &vector)
                .await
                .unwrap();
            seed.commit().await.unwrap();
        }
        let mut insert = store.new_txn(false).await.unwrap();
        let mut delete = store.new_txn(false).await.unwrap();
        let other = crate::support::Corpus::new(2).vector(DIMENSIONS);
        {
            let kv = KvNodeStore::new(&mut insert, KV_COLLECTION, KV_INDEX, 0);
            DiskAnn::try_new(kv, Metric::Cosine, params(), SEED)
                .unwrap()
                .insert(NodeId(2), &other)
                .await
                .unwrap();
        }
        {
            let kv = KvNodeStore::new(&mut delete, KV_COLLECTION, KV_INDEX, 0);
            assert!(DiskAnn::try_new(kv, Metric::Cosine, params(), SEED)
                .unwrap()
                .delete(NodeId(1))
                .await
                .unwrap());
        }
        insert.commit().await.unwrap();
        delete.commit().await.unwrap();
        assert_eq!(counter(&store, KV_COLLECTION, KV_INDEX).await, Some(1));
    })
    .unwrap();
}

#[test]
fn legacy_kv_initializers_conflict_and_discard_leaves_count() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let mut a = store.new_txn(false).await.unwrap();
        let mut b = store.new_txn(false).await.unwrap();
        for (txn, id) in [(&mut a, 1), (&mut b, 2)] {
            let kv = KvNodeStore::new(txn, KV_COLLECTION, KV_INDEX, 0);
            let mut index = DiskAnn::try_new(kv, Metric::Cosine, params(), SEED).unwrap();
            index
                .insert(
                    NodeId(id),
                    &crate::support::Corpus::new(id).vector(DIMENSIONS),
                )
                .await
                .unwrap();
        }
        a.commit().await.unwrap();
        assert!(matches!(
            b.commit().await,
            Err(storage::Error::TxnConflictDetails(_))
        ));
        assert_eq!(counter(&store, KV_COLLECTION, KV_INDEX).await, Some(1));
        let mut discarded = store.new_txn(false).await.unwrap();
        {
            let kv = KvNodeStore::new(&mut discarded, KV_COLLECTION, KV_INDEX, 0);
            let mut index = DiskAnn::try_new(kv, Metric::Cosine, params(), SEED).unwrap();
            index
                .insert(
                    NodeId(3),
                    &crate::support::Corpus::new(3).vector(DIMENSIONS),
                )
                .await
                .unwrap();
        }
        discarded.discard();
        assert_eq!(counter(&store, KV_COLLECTION, KV_INDEX).await, Some(1));
    })
    .unwrap();
}

#[test]
fn legacy_kv_delete_and_replacement_initialize_the_count() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let vector = crate::support::Corpus::new(1).vector(DIMENSIONS);
        {
            let mut txn = store.new_txn(false).await.unwrap();
            let mut kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
            kv.put_node(Node {
                id: NodeId(1),
                vector: vector.clone(),
                layers: Vec::new(),
                deleted: false,
            })
            .await
            .unwrap();
            txn.commit().await.unwrap();
        }
        {
            let mut txn = store.new_txn(false).await.unwrap();
            let kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
            let mut index = DiskAnn::try_new(kv, Metric::Cosine, params(), SEED).unwrap();
            assert!(index.delete(NodeId(1)).await.unwrap());
            txn.commit().await.unwrap();
        }
        assert_eq!(counter(&store, KV_COLLECTION, KV_INDEX).await, Some(0));
        {
            let mut txn = store.new_txn(false).await.unwrap();
            let kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
            let mut index = DiskAnn::try_new(kv, Metric::Cosine, params(), SEED).unwrap();
            index.insert(NodeId(2), &vector).await.unwrap();
            txn.commit().await.unwrap();
        }
        assert_eq!(counter(&store, KV_COLLECTION, KV_INDEX).await, Some(1));

        // A replacement-only legacy commit initializes the count unchanged.
        let store = RegolithStore::in_memory().unwrap();
        {
            let mut txn = store.new_txn(false).await.unwrap();
            let mut kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
            kv.put_node(Node {
                id: NodeId(5),
                vector: vector.clone(),
                layers: Vec::new(),
                deleted: false,
            })
            .await
            .unwrap();
            txn.commit().await.unwrap();
        }
        {
            let mut txn = store.new_txn(false).await.unwrap();
            let kv = KvNodeStore::new(&mut txn, KV_COLLECTION, KV_INDEX, 0);
            let mut index = DiskAnn::try_new(kv, Metric::Cosine, params(), SEED).unwrap();
            index.insert(NodeId(5), &vector).await.unwrap();
            txn.commit().await.unwrap();
        }
        assert_eq!(counter(&store, KV_COLLECTION, KV_INDEX).await, Some(1));
    })
    .unwrap();
}

#[test]
fn a_trained_graph_meets_the_recall_gate() {
    workers::block_on(async {
        let (vectors, queries) = corpus();
        let index = built(&vectors).await;
        let state = index.state().await.unwrap().expect("trained");
        assert_eq!(state.live, CORPUS as u64);
        assert_eq!(state.m, 8);

        let recall = recall(&index, &vectors, &all(CORPUS), &queries).await;
        assert!(recall >= 0.9, "recall@{K} is {recall}");
    })
    .unwrap()
}

/// The memory bound rests on this: a record never holds more than the slack
/// limit of edges, so one read and one record's codes rank any hop. Back-edges
/// may grow a record past `R` without a re-prune, which is what keeps an insert
/// from pruning every full neighbour it links to.
#[test]
fn records_stay_within_the_slack_limit() {
    workers::block_on(async {
        let (vectors, _) = corpus();
        let index = built(&vectors).await;
        let m = index.state().await.unwrap().unwrap().m as usize;
        let limit = params().slack_limit();
        let r = params().r as usize;
        assert!(limit > r);
        let (mut records, mut over_r) = (0, 0);
        index
            .store()
            .iterate_aux(codec::GRAPH, b"", &mut |_, value| {
                let record = codec::decode_record(value, m)?;
                assert!(record.neighbors.len() <= limit);
                assert!(
                    !record.neighbors.is_empty(),
                    "an isolated node is unreachable"
                );
                records += 1;
                over_r += usize::from(record.neighbors.len() > r);
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(records, CORPUS);
        assert!(over_r > 0, "no record used its slack");
    })
    .unwrap()
}

#[test]
fn an_insert_after_training_is_found() {
    workers::block_on(async {
        let (vectors, _) = corpus();
        let mut index = built(&vectors).await;
        let fresh = crate::support::Corpus::new(0xF2E5).vector(DIMENSIONS);
        let id = NodeId(CORPUS as u64 + 1);
        index.insert(id, &fresh).await.unwrap();

        let hits = index.search(fresh.as_slice(), K, None).await.unwrap();
        assert_eq!(hits[0].id, id, "a vector is nearest itself");
        assert_eq!(
            index.state().await.unwrap().unwrap().live,
            CORPUS as u64,
            "the insert is pending, not in the graph yet"
        );
        assert_eq!(pending(&index).await, 1);
    })
    .unwrap()
}

#[test]
fn a_reinsert_replaces_the_vector() {
    workers::block_on(async {
        let (vectors, _) = corpus();
        let mut index = built(&vectors).await;
        let moved = crate::support::Corpus::new(0x40FE).vector(DIMENSIONS);
        index.insert(NodeId(7), &moved).await.unwrap();

        let hits = index.search(moved.as_slice(), 1, None).await.unwrap();
        assert_eq!(hits[0].id, NodeId(7));
        assert_eq!(
            index.state().await.unwrap().unwrap().live,
            CORPUS as u64,
            "a re-insert is not a new node"
        );
    })
    .unwrap()
}

#[test]
fn deletes_are_never_returned_and_consolidate() {
    workers::block_on(async {
        let (vectors, queries) = corpus();
        let mut index = built(&vectors).await;
        let mut live = all(CORPUS);
        for id in (1..=CORPUS as u64).step_by(5) {
            assert!(index.delete(NodeId(id)).await.unwrap());
            live.remove(&id);
        }
        for query in &queries {
            for hit in index.search(query.as_slice(), K, None).await.unwrap() {
                assert!(live.contains(&hit.id.0), "returned deleted {:?}", hit.id);
            }
        }

        assert!(
            index.should_build().await.unwrap(),
            "a fifth deleted is due"
        );
        index.build().await.unwrap();
        let state = index.state().await.unwrap().unwrap();
        assert_eq!(state.live, live.len() as u64);
        assert_eq!(count(&index, codec::DELETED).await, 0);
        assert!(!index.should_build().await.unwrap());

        let recall = recall(&index, &vectors, &live, &queries).await;
        assert!(recall >= 0.9, "recall@{K} after consolidation is {recall}");
    })
    .unwrap()
}

/// FreshVamana's claim (paper Fig. 2): with `alpha > 1`, recall holds across
/// repeated cycles of deleting and re-inserting a slice of the index.
#[test]
fn recall_is_stable_across_update_cycles() {
    workers::block_on(async {
        let (vectors, queries) = corpus();
        let mut index = built(&vectors).await;
        let live = all(CORPUS);
        let first = recall(&index, &vectors, &live, &queries).await;

        for cycle in 0..5u64 {
            let slice: Vec<u64> = (1..=CORPUS as u64)
                .filter(|id| (id + cycle) % 10 == 0)
                .collect();
            for id in &slice {
                index.delete(NodeId(*id)).await.unwrap();
            }
            index.build().await.unwrap();
            for id in &slice {
                index
                    .insert(NodeId(*id), &vectors[*id as usize - 1])
                    .await
                    .unwrap();
            }
            let now = recall(&index, &vectors, &live, &queries).await;
            assert!(
                now >= first - 0.05,
                "cycle {cycle}: recall fell from {first} to {now}"
            );
        }
    })
    .unwrap()
}

#[test]
fn filtered_search_returns_only_admitted_nodes() {
    workers::block_on(async {
        let (vectors, queries) = corpus();
        let index = built(&vectors).await;
        let even = |id: NodeId| id.0.is_multiple_of(2);
        for query in &queries {
            let hits = index
                .search_where(query.as_slice(), K, None, &even)
                .await
                .unwrap();
            assert_eq!(hits.len(), K);
            assert!(hits.iter().all(|hit| even(hit.id)));
        }

        // Too selective for the walk to fill `K`: the exact scan answers instead.
        let only = |id: NodeId| id.0 == 42;
        let hits = index
            .search_where(queries[0].as_slice(), K, None, &only)
            .await
            .unwrap();
        assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), [NodeId(42)]);
    })
    .unwrap()
}

#[test]
fn a_query_of_the_wrong_width_is_refused() {
    workers::block_on(async {
        let (vectors, _) = corpus();
        let index = built(&vectors).await;
        let err = index
            .search(&[1.0f32; DIMENSIONS + 1], K, None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("dimension"), "got: {err}");
    })
    .unwrap()
}

#[test]
fn a_dot_product_metric_is_refused() {
    let err =
        DiskAnn::try_new(MemoryNodeStore::new(), Metric::NegativeDot, params(), SEED).unwrap_err();
    assert!(err.to_string().contains("squared distance"), "got: {err}");
}

/// Counts graph-record reads (one per node a walk expands, and how many of
/// them found a record) and code-reload visits.
pub struct Counting {
    pub inner: MemoryNodeStore,
    pub record_reads: std::sync::atomic::AtomicUsize,
    pub record_hits: std::sync::atomic::AtomicUsize,
    code_visits: std::sync::atomic::AtomicUsize,
    code_reads: std::sync::atomic::AtomicUsize,
    node_scans: std::sync::atomic::AtomicUsize,
    node_visits: std::sync::atomic::AtomicUsize,
}

impl Counting {
    pub fn new(inner: MemoryNodeStore) -> Self {
        Self {
            inner,
            record_reads: Default::default(),
            record_hits: Default::default(),
            code_visits: Default::default(),
            code_reads: Default::default(),
            node_scans: Default::default(),
            node_visits: Default::default(),
        }
    }

    /// Node scans and the nodes they visited.
    pub(super) fn node_scans(&self) -> usize {
        self.node_scans.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(super) fn node_visits(&self) -> usize {
        self.node_visits.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Point reads of a node's code.
    pub(super) fn code_reads(&self) -> usize {
        self.code_reads.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(super) fn code_visits(&self) -> usize {
        self.code_visits.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[async_trait::async_trait]
impl VectorNodeStore for Counting {
    async fn get_node(
        &self,
        id: NodeId,
    ) -> db::index::error::Result<Option<db::index::vector::store::Node>> {
        self.inner.get_node(id).await
    }
    async fn put_node(
        &mut self,
        node: db::index::vector::store::Node,
    ) -> db::index::error::Result<()> {
        self.inner.put_node(node).await
    }
    async fn get_meta(&self) -> db::index::error::Result<Option<db::index::vector::store::Meta>> {
        self.inner.get_meta().await
    }
    async fn put_meta(
        &mut self,
        meta: db::index::vector::store::Meta,
    ) -> db::index::error::Result<()> {
        self.inner.put_meta(meta).await
    }
    async fn scan_nodes(
        &self,
        limit: usize,
        visit: &mut dyn db::index::vector::store::IterateNodesCallback,
    ) -> db::index::error::Result<bool> {
        self.node_scans
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner
            .scan_nodes(limit, &mut |node| {
                self.node_visits
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                visit(node)
            })
            .await
    }
    async fn clear(&mut self) -> db::index::error::Result<()> {
        self.inner.clear().await
    }
    async fn get_aux_advisory(
        &self,
        kind: u8,
        key: &[u8],
    ) -> db::index::error::Result<Option<bytes::Bytes>> {
        self.inner.get_aux_advisory(kind, key).await
    }
    async fn get_aux(
        &self,
        kind: u8,
        key: &[u8],
    ) -> db::index::error::Result<Option<bytes::Bytes>> {
        let value = self.inner.get_aux(kind, key).await?;
        if kind == codec::GRAPH {
            self.record_reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.record_hits.fetch_add(
                usize::from(value.is_some()),
                std::sync::atomic::Ordering::Relaxed,
            );
        } else if kind == codec::CODE {
            self.code_reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(value)
    }
    async fn put_aux(
        &mut self,
        kind: u8,
        key: &[u8],
        value: &[u8],
    ) -> db::index::error::Result<()> {
        self.inner.put_aux(kind, key, value).await
    }
    async fn write_aux_from_nodes(
        &mut self,
        kind: u8,
        encode: &mut dyn db::index::vector::store::WriteAuxFromNodesCallback,
    ) -> db::index::error::Result<u64> {
        self.inner.write_aux_from_nodes(kind, encode).await
    }
    async fn delete_aux(&mut self, kind: u8, key: &[u8]) -> db::index::error::Result<()> {
        self.inner.delete_aux(kind, key).await
    }
    async fn pending_log_head(&self) -> db::index::error::Result<u64> {
        self.inner.pending_log_head().await
    }
    async fn append_pending_log(&mut self, entry: &[u8]) -> db::index::error::Result<()> {
        self.inner.append_pending_log(entry).await
    }
    async fn pending_log_entry(
        &self,
        position: u64,
    ) -> db::index::error::Result<Option<bytes::Bytes>> {
        self.inner.pending_log_entry(position).await
    }
    async fn iterate_pending_log(
        &self,
        visit: &mut dyn db::index::vector::store::IteratePendingLogCallback,
    ) -> db::index::error::Result<()> {
        self.inner.iterate_pending_log(visit).await
    }
    async fn truncate_pending_log(
        &mut self,
        from: u64,
        through: u64,
    ) -> db::index::error::Result<()> {
        self.inner.truncate_pending_log(from, through).await
    }
    async fn pending_log_tail(&self) -> db::index::error::Result<Option<u64>> {
        self.inner.pending_log_tail().await
    }
    async fn iterate_aux(
        &self,
        kind: u8,
        key_prefix: &[u8],
        visit: &mut dyn db::index::vector::store::IterateAuxCallback,
    ) -> db::index::error::Result<()> {
        self.inner.iterate_aux(kind, key_prefix, visit).await
    }
    async fn iterate_aux_while(
        &self,
        kind: u8,
        key_prefix: &[u8],
        visit: &mut dyn db::index::vector::store::IterateAuxWhileCallback,
    ) -> db::index::error::Result<()> {
        self.inner
            .iterate_aux_while(kind, key_prefix, &mut |key: &[u8], value: &[u8]| {
                self.code_visits
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                visit(key, value)
            })
            .await
    }
}

/// A walk's memory must not grow with the corpus. Rewire the graph into a
/// chain where each node's only edge leads somewhere nearer the query: an
/// unbounded walk follows it through every node even at `L = 1`.
#[test]
fn a_walk_is_bounded_even_along_an_ever_closer_chain() {
    workers::block_on(async {
        use db::index::vector::engine::ivf;
        use db::index::vector::quantize::{ProductQuantizer, Quantizer};
        use std::sync::atomic::Ordering;

        let (vectors, queries) = corpus();
        let store = Counting::new(MemoryNodeStore::new());
        let mut index = DiskAnn::try_new(store, Metric::Cosine, params(), SEED).unwrap();
        for (i, vector) in vectors.iter().enumerate() {
            index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
        }
        index.build().await.unwrap();
        let mut state = index.state().await.unwrap().unwrap();
        let m = state.m as usize;

        let mut books = Vec::new();
        for sub in 0..state.m {
            let bytes = index
                .store()
                .get_aux(codec::CODEBOOK, &sub.to_be_bytes())
                .await
                .unwrap()
                .unwrap();
            books.push(ivf::decode_centroids(&bytes).unwrap());
        }
        let pq = ProductQuantizer::from_books(DIMENSIONS, books).unwrap();
        let query = Metric::Cosine.prepare(&queries[0]);
        let table = pq.distance_table(&query);

        let mut codes = Vec::new();
        index
            .store()
            .iterate_aux(codec::GRAPH, b"", &mut |key, value| {
                let record = codec::decode_record(value, m)?;
                codes.push((codec::id_from_key(key)?, record.code));
                Ok(())
            })
            .await
            .unwrap();
        // Farthest first, so every hop is an improvement and the walk never stops
        // on its own.
        codes.sort_by(|a, b| {
            pq.distance(&table, &b.1)
                .total_cmp(&pq.distance(&table, &a.1))
        });
        for pair in codes.windows(2) {
            let record = codec::Record {
                code: pair[0].1.clone(),
                neighbors: vec![(pair[1].0, pair[1].1.clone())],
            };
            index
                .store_mut()
                .put_aux(
                    codec::GRAPH,
                    &codec::record_key(pair[0].0),
                    &codec::encode_record(&record),
                )
                .await
                .unwrap();
        }
        state.entry = Some(codes[0].0);
        index
            .store_mut()
            .put_aux(
                codec::GRAPH_STATE,
                b"",
                &codec::encode_graph_state(&state.graph()),
            )
            .await
            .unwrap();

        index.store().record_reads.store(0, Ordering::Relaxed);
        index.search(query.as_slice(), 1, Some(1)).await.unwrap();
        let reads = index.store().record_reads.load(Ordering::Relaxed);
        let budget = params().walk_budget(1);
        assert!(
            reads <= budget + 1,
            "a walk at L = 1 read {reads} records of {CORPUS}; its budget is {budget}"
        );
    })
    .unwrap()
}

/// Entries of one aux kind: graph records, pending inserts, or tombstones.
pub async fn count(index: &DiskAnn<MemoryNodeStore>, kind: u8) -> usize {
    let mut n = 0;
    index
        .store()
        .iterate_aux(kind, b"", &mut |_, _| {
            n += 1;
            Ok(())
        })
        .await
        .unwrap();
    n
}

/// How many entries the pending log holds: one per insert since the last merge.
pub async fn pending(index: &DiskAnn<MemoryNodeStore>) -> usize {
    let mut n = 0;
    index
        .store()
        .iterate_pending_log(&mut |_, _| {
            n += 1;
            Ok(std::ops::ControlFlow::Continue(()))
        })
        .await
        .unwrap();
    n
}
