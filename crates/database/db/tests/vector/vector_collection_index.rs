//! The vector index seen through `CollectionIndex`: what a document write does
//! to the graph.

use db::index::vector::engine::ivf;
use db::index::vector::index::VectorIndex;
use db::index::vector::store::KvNodeStore;
use db::index::vector::store::NodeId;
use db::index::vector::store::VectorNodeStore;
use document::NormalValue;
use schema::DistanceMetric;
use schema::HnswParams;
use schema::IndexDescription;
use schema::IndexedFieldDescription;
use schema::IvfFlatParams;
use schema::VectorAlgorithm;
use schema::VectorIndexDescription;
use storage::corekv::Store;
use storage::corekv::Txn;
use storage::index::CollectionIndex;
use storage::RegolithStore;

const COLLECTION: u32 = 7;
const DIMENSIONS: u32 = 4;

fn vector_config(dimensions: u32) -> VectorIndexDescription {
    VectorIndexDescription {
        algorithm: VectorAlgorithm::Hnsw,
        metric: DistanceMetric::Cosine,
        dimensions,
        hnsw: Some(HnswParams::default()),
        ivfpq: None,
        ivfflat: None,
        ssg: None,
        diskann: None,
        maintenance: Default::default(),
        deferred: None,
    }
}

fn description(dimensions: u32) -> IndexDescription {
    IndexDescription {
        name: "by_embedding".to_string(),
        id: 3,
        fields: vec![IndexedFieldDescription {
            name: "embedding".to_string(),
            descending: false,
        }],
        unique: false,
        kind: None,
        auto_generated: false,
    }
    .as_vector(vector_config(dimensions))
}

fn index() -> VectorIndex {
    VectorIndex::try_new(COLLECTION, description(DIMENSIONS)).expect("a valid vector description")
}

#[test]
fn parameter_validation_bounds_ssg_staging_graph() {
    use db::index::vector::params::{MAX_EF_CONSTRUCTION, MAX_EF_SEARCH, MAX_M};
    for hnsw in [
        HnswParams {
            m: MAX_M as u32 + 1,
            ..HnswParams::default()
        },
        HnswParams {
            ef_construction: MAX_EF_CONSTRUCTION as u32 + 1,
            ..HnswParams::default()
        },
        HnswParams {
            ef_search: MAX_EF_SEARCH as u32 + 1,
            ..HnswParams::default()
        },
    ] {
        let mut config = vector_config(DIMENSIONS);
        config.algorithm = VectorAlgorithm::Ssg;
        config.hnsw = Some(hnsw);
        assert!(
            VectorIndex::try_new(COLLECTION, description(DIMENSIONS).as_vector(config)).is_err()
        );
        config.algorithm = VectorAlgorithm::Flat;
        assert!(
            VectorIndex::try_new(COLLECTION, description(DIMENSIONS).as_vector(config)).is_ok()
        );
    }
}

#[test]
fn parameter_validation_requires_pq_m_to_divide_dimensions() {
    for (dimensions, m, valid) in [
        (768, 5, false),
        (4, 8, false),
        (768, 8, true),
        (7, 0, true),
        (0, 5, true),
    ] {
        let mut config = vector_config(dimensions);
        config.algorithm = VectorAlgorithm::IvfPq;
        config.ivfpq = Some(schema::IvfPqParams {
            m,
            ..schema::IvfPqParams::default()
        });
        assert_eq!(
            VectorIndex::try_new(COLLECTION, description(dimensions).as_vector(config)).is_ok(),
            valid,
            "dimensions={dimensions}, m={m}"
        );
    }
}

#[test]
fn parameter_validation_rejects_inferred_pq_width_before_writing() {
    workers::block_on(async {
        use db::index::vector::engine::{
            ann::VectorIndexEngine,
            ivf::pq::{IvfPq, IvfPqParams},
        };
        use db::index::vector::store::MemoryNodeStore;
        use defra_core::vector::Metric;
        let mut index = IvfPq::try_new(
            MemoryNodeStore::new(),
            Metric::Cosine,
            IvfPqParams {
                m: 3,
                ..IvfPqParams::default()
            },
            1,
        )
        .unwrap();
        assert!(index.insert(NodeId(1), &[1.0; 4]).await.is_err());
        assert!(index.store().get_node(NodeId(1)).await.unwrap().is_none());
        index.insert(NodeId(1), &[1.0; 6]).await.unwrap();
    })
    .unwrap()
}

async fn txn(store: &RegolithStore) -> Box<dyn Txn> {
    store.new_txn(false).await.unwrap()
}

fn wide(values: &[f64]) -> Vec<NormalValue> {
    vec![NormalValue::Float64Array(values.to_vec())]
}

fn narrow(values: &[f32]) -> Vec<NormalValue> {
    vec![NormalValue::Float32Array(values.to_vec())]
}

/// How many live nodes the index holds, read back through a fresh transaction.
async fn live_ids(store: &RegolithStore, index: &VectorIndex) -> Vec<NodeId> {
    let mut read = txn(store).await;
    let kv = KvNodeStore::new(&mut read, COLLECTION, index.description().id, 0);
    let mut ids = Vec::new();
    kv.iterate_nodes(&mut |node| {
        ids.push(node.id);
        Ok(())
    })
    .await
    .unwrap();
    ids.sort();
    ids
}

#[test]
fn a_saved_document_becomes_a_searchable_node() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();

        let mut write = txn(&store).await;
        for (id, values) in [
            (1u64, wide(&[1.0, 0.0, 0.0, 0.0])),
            (2, wide(&[0.0, 1.0, 0.0, 0.0])),
            (3, wide(&[0.9, 0.1, 0.0, 0.0])),
        ] {
            index.save(&mut write, id, &values).await.unwrap();
        }
        write.commit().await.unwrap();

        assert_eq!(
            live_ids(&store, &index).await,
            vec![NodeId(1), NodeId(2), NodeId(3)]
        );
    })
    .unwrap()
}

/// Every width a document field can carry must be accepted, and all of them
/// must store the same direction. `f32`/`f64` carry the value exactly;
/// `IntArray` carries the same whole numbers.
#[test]
fn every_element_width_indexes_identically() {
    workers::block_on(async {
        let components = [3.0f32, -2.0, 6.0, 1.0];
        let as_wide: Vec<f64> = components.iter().map(|x| *x as f64).collect();
        let as_int: Vec<i64> = components.iter().map(|x| *x as i64).collect();

        let mut stored = Vec::new();
        for values in [
            narrow(&components),
            wide(&as_wide),
            vec![NormalValue::IntArray(as_int)],
        ] {
            let store = RegolithStore::in_memory().unwrap();
            let index = index();
            let mut write = txn(&store).await;
            index.save(&mut write, 1, &values).await.unwrap();
            write.commit().await.unwrap();

            let mut read = txn(&store).await;
            let kv = KvNodeStore::new(&mut read, COLLECTION, 3, 0);
            stored.push(kv.get_node(NodeId(1)).await.unwrap().unwrap().vector);
        }
        assert!(
            stored.windows(2).all(|pair| pair[0] == pair[1]),
            "the widths stored different data: {stored:?}"
        );
    })
    .unwrap()
}

/// Go's `Similarity` accepts a vector "of type Int, Float32 or Float64", so a
/// peer can send an integer vector and this must index it, not refuse it.
#[test]
fn an_integer_vector_is_accepted() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();
        let mut write = txn(&store).await;
        index
            .save(&mut write, 1, &[NormalValue::IntArray(vec![3, 0, 4, 0])])
            .await
            .unwrap();
        index
            .save(
                &mut write,
                2,
                &[NormalValue::NillableIntArray(Some(vec![0, 1, 0, 0]))],
            )
            .await
            .unwrap();
        write.commit().await.unwrap();

        assert_eq!(live_ids(&store, &index).await, vec![NodeId(1), NodeId(2)]);

        // Stored normalized, and 3-0-4-0 has norm 5, so the direction is preserved.
        let mut read = txn(&store).await;
        let kv = KvNodeStore::new(&mut read, COLLECTION, 3, 0);
        let node = kv.get_node(NodeId(1)).await.unwrap().unwrap();
        assert!((node.vector[0] - 0.6).abs() < 1e-6);
        assert!((node.vector[2] - 0.8).abs() < 1e-6);
    })
    .unwrap()
}

/// A vector is one value. Indexing it component-by-component would be both
/// wrong and enormous, so the whole array must reach the index intact.
#[test]
fn a_vector_is_indexed_whole_not_per_component() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();
        let mut write = txn(&store).await;
        index
            .save(&mut write, 1, &wide(&[1.0, 2.0, 3.0, 4.0]))
            .await
            .unwrap();
        write.commit().await.unwrap();

        let mut read = txn(&store).await;
        let kv = KvNodeStore::new(&mut read, COLLECTION, 3, 0);
        let node = kv.get_node(NodeId(1)).await.unwrap().unwrap();
        assert_eq!(
            node.vector.len(),
            DIMENSIONS as usize,
            "the stored node must hold the whole vector"
        );
        assert_eq!(live_ids(&store, &index).await, vec![NodeId(1)]);
    })
    .unwrap()
}

/// A document with no vector is simply not in the index, which is the same
/// answer a null field gives.
#[test]
fn documents_without_a_usable_vector_are_not_indexed() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();
        let mut write = txn(&store).await;

        for (id, values) in [
            (1u64, vec![NormalValue::Null]),
            (2, vec![NormalValue::NillableFloat64Array(None)]),
            // No direction: cosine cannot rank it against anything.
            (3, wide(&[0.0, 0.0, 0.0, 0.0])),
            (4, Vec::new()),
        ] {
            index.save(&mut write, id, &values).await.unwrap();
        }
        index
            .save(&mut write, 5, &wide(&[1.0, 0.0, 0.0, 0.0]))
            .await
            .unwrap();
        write.commit().await.unwrap();

        assert_eq!(live_ids(&store, &index).await, vec![NodeId(5)]);
    })
    .unwrap()
}

/// A dimension mismatch is a user error worth naming, unlike a missing vector.
#[test]
fn a_dimension_mismatch_is_rejected() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();
        let mut write = txn(&store).await;

        let err = index
            .save(&mut write, 1, &wide(&[1.0, 0.0]))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("expects 4 dimensions"),
            "the error must name what was expected, got: {err}"
        );

        // Declaring zero dimensions means an embedding model fixes the length, so
        // the description has nothing to check against and the first vector
        // indexed fixes it instead. Everything after must still agree: a mixed
        // index would rank on the shared leading elements.
        let free = VectorIndex::try_new(COLLECTION, description(0)).unwrap();
        free.save(&mut write, 2, &wide(&[1.0, 0.0])).await.unwrap();
        let err = free
            .save(&mut write, 3, &wide(&[1.0, 0.0, 0.0]))
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "vector index holds 2-dimension vectors, got 3"
        );
    })
    .unwrap()
}

#[test]
fn deleting_a_document_removes_it_from_results() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();

        let mut write = txn(&store).await;
        index
            .save(&mut write, 1, &wide(&[1.0, 0.0, 0.0, 0.0]))
            .await
            .unwrap();
        index
            .save(&mut write, 2, &wide(&[0.0, 1.0, 0.0, 0.0]))
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert_eq!(live_ids(&store, &index).await.len(), 2);

        let mut write = txn(&store).await;
        index.delete(&mut write, 1, &[]).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(live_ids(&store, &index).await, vec![NodeId(2)]);
    })
    .unwrap()
}

/// A field that became null must not leave the old vector ranking.
#[test]
fn clearing_a_vector_on_update_removes_the_node() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();

        let mut write = txn(&store).await;
        let original = wide(&[1.0, 0.0, 0.0, 0.0]);
        index.save(&mut write, 1, &original).await.unwrap();
        index
            .save(&mut write, 2, &wide(&[0.0, 1.0, 0.0, 0.0]))
            .await
            .unwrap();
        write.commit().await.unwrap();

        let mut write = txn(&store).await;
        index
            .update(&mut write, 1, &original, &[NormalValue::Null])
            .await
            .unwrap();
        write.commit().await.unwrap();

        assert_eq!(live_ids(&store, &index).await, vec![NodeId(2)]);
    })
    .unwrap()
}

#[test]
fn dropping_the_index_removes_every_key() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();

        let mut write = txn(&store).await;
        for id in 1..=20u64 {
            let angle = id as f64 * 0.3;
            index
                .save(
                    &mut write,
                    id,
                    &wide(&[angle.sin(), angle.cos(), 0.5, 0.25]),
                )
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        assert_eq!(live_ids(&store, &index).await.len(), 20);

        let mut write = txn(&store).await;
        index.remove_all(&mut write).await.unwrap();
        write.commit().await.unwrap();

        assert!(live_ids(&store, &index).await.is_empty());
        let mut read = txn(&store).await;
        let kv = KvNodeStore::new(&mut read, COLLECTION, 3, 0);
        assert_eq!(
            kv.get_meta().await.unwrap(),
            None,
            "the meta key must go too"
        );
    })
    .unwrap()
}

/// Keys under `prefix`, read back through a fresh transaction.
async fn count_keys(store: &RegolithStore, prefix: Vec<u8>) -> usize {
    let read = txn(store).await;
    let mut iter = read
        .iterator(
            storage::corekv::IterOptions::default()
                .with_prefix(prefix)
                .with_keys_only(true),
        )
        .await
        .unwrap();
    let mut count = 0;
    while iter.next().await.unwrap().is_some() {
        count += 1;
    }
    iter.close().await.unwrap();
    count
}

/// A build holding five epoch keys and five pending-log entries with a
/// hole at position 3. Returns the two families' prefixes.
async fn build_with_pending_log(store: &RegolithStore, index: &VectorIndex) -> (Vec<u8>, Vec<u8>) {
    let id = index.description().id;
    for entry in 0..6u8 {
        let mut write = txn(store).await;
        {
            let mut build = KvNodeStore::new(&mut write, COLLECTION, id, 0);
            if entry < 5 {
                build.put_aux(1, &[entry], b"aux").await.unwrap();
            }
            build.append_pending_log(&[entry]).await.unwrap();
        }
        write.commit().await.unwrap();
    }
    let mut write = txn(store).await;
    KvNodeStore::new(&mut write, COLLECTION, id, 0)
        .truncate_pending_log(3, 3)
        .await
        .unwrap();
    write.commit().await.unwrap();
    let epoch = storage::keys::datastore::vector_epoch_prefix(COLLECTION, id, 0);
    let log = storage::keys::datastore::vector_pending_log(COLLECTION, id, 0)
        .entry_prefix()
        .to_vec();
    assert_eq!(count_keys(store, epoch.clone()).await, 5);
    assert_eq!(count_keys(store, log.clone()).await, 5);
    (epoch, log)
}

/// A drop pages through the index in bounded transactions. The pending log
/// lies outside the epoch prefix, so paging that prefix alone left one entry
/// per deferred write behind for good. Each page removes at most its limit,
/// across both families, and reports exactly what it removed.
#[test]
#[mantra_macros::req_test("defra.index.vector.drop_pending_entries")]
fn a_paged_drop_removes_the_pending_log_within_each_page() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();
        let (epoch, log) = build_with_pending_log(&store, &index).await;

        let mut after = None;
        let mut pages = Vec::new();
        loop {
            let before =
                count_keys(&store, epoch.clone()).await + count_keys(&store, log.clone()).await;
            let mut write = txn(&store).await;
            let (removed, last) = index
                .remove_page(&mut write, after.as_deref(), 2)
                .await
                .unwrap();
            write.commit().await.unwrap();
            let gone = before
                - count_keys(&store, epoch.clone()).await
                - count_keys(&store, log.clone()).await;
            assert_eq!(removed, gone, "a page reports exactly what it removed");
            pages.push(removed);
            if removed < 2 {
                break;
            }
            after = last;
        }

        // The third page crosses into the log; the fourth visits 2 and 4
        // and must count the two stored rows, not the span of positions.
        assert_eq!(pages, [2, 2, 2, 2, 2, 0]);
        assert_eq!(count_keys(&store, epoch).await, 0, "the build's keys go");
        assert_eq!(
            count_keys(&store, log).await,
            0,
            "every pending entry goes with the index"
        );
    })
    .unwrap()
}

/// Removing the whole index at once removes the same two families.
#[test]
#[mantra_macros::req_test("defra.index.vector.drop_pending_entries")]
fn remove_all_removes_the_pending_log() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();
        let (epoch, log) = build_with_pending_log(&store, &index).await;

        let mut write = txn(&store).await;
        index.remove_all(&mut write).await.unwrap();
        write.commit().await.unwrap();

        assert_eq!(count_keys(&store, epoch).await, 0, "the build's keys go");
        assert_eq!(
            count_keys(&store, log).await,
            0,
            "every pending entry goes with the index"
        );
    })
    .unwrap()
}

fn epoch_prefix(index: &VectorIndex, epoch: u32) -> Vec<u8> {
    storage::keys::datastore::vector_epoch_prefix(COLLECTION, index.description().id, epoch)
}

fn pending_prefix(index: &VectorIndex, epoch: u32) -> Vec<u8> {
    storage::keys::datastore::vector_pending_log(COLLECTION, index.description().id, epoch)
        .entry_prefix()
        .to_vec()
}

#[test]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
fn epoch_cleanup_is_bounded_resumes_and_preserves_new_writes() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();
        for id in 1..=12u64 {
            let mut write = txn(&store).await;
            {
                let mut build = KvNodeStore::new(&mut write, COLLECTION, index.description().id, 0);
                build.put_aux(1, &id.to_be_bytes(), b"old").await.unwrap();
                build.append_pending_log(&[id as u8]).await.unwrap();
            }
            write.commit().await.unwrap();
        }

        let mut write = txn(&store).await;
        assert!(index.begin_epoch_cleanup(&mut write).await.unwrap());
        write.commit().await.unwrap();

        let mut write = txn(&store).await;
        index
            .save(&mut write, 100, &wide(&[1.0, 0.0, 0.0, 0.0]))
            .await
            .unwrap();
        write.commit().await.unwrap();

        let mut write = txn(&store).await;
        assert!(
            !index.cleanup_page(&mut write, 3).await.unwrap(),
            "the first page leaves the old epoch for a later attempt"
        );
        write.commit().await.unwrap();

        let mut write = txn(&store).await;
        assert!(
            !index.begin_epoch_cleanup(&mut write).await.unwrap(),
            "a resumed cleanup does not move the live pointer again"
        );
        write.commit().await.unwrap();

        loop {
            let mut write = txn(&store).await;
            let done = index.cleanup_page(&mut write, 3).await.unwrap();
            write.commit().await.unwrap();
            if done {
                break;
            }
        }

        assert_eq!(count_keys(&store, epoch_prefix(&index, 0)).await, 0);
        assert_eq!(count_keys(&store, pending_prefix(&index, 0)).await, 0);
        assert!(count_keys(&store, epoch_prefix(&index, 1)).await >= 1);
        let mut read = txn(&store).await;
        let live = KvNodeStore::new(&mut read, COLLECTION, index.description().id, 1);
        assert!(live.get_node(NodeId(100)).await.unwrap().is_some());
        read.discard();

        let mut write = txn(&store).await;
        assert!(
            index.begin_epoch_cleanup(&mut write).await.unwrap(),
            "a completed resume can retire the next live epoch"
        );
        write.commit().await.unwrap();
        loop {
            let mut write = txn(&store).await;
            let done = index.cleanup_page(&mut write, 3).await.unwrap();
            write.commit().await.unwrap();
            if done {
                break;
            }
        }
        assert_eq!(count_keys(&store, epoch_prefix(&index, 1)).await, 0);
        assert_eq!(count_keys(&store, pending_prefix(&index, 1)).await, 0);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
fn a_discarded_epoch_switch_leaves_the_live_graph_in_place() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let index = index();
        let mut write = txn(&store).await;
        index
            .save(&mut write, 1, &wide(&[1.0, 0.0, 0.0, 0.0]))
            .await
            .unwrap();
        write.commit().await.unwrap();

        let mut write = txn(&store).await;
        assert!(index.begin_epoch_cleanup(&mut write).await.unwrap());
        write.discard();

        let mut write = txn(&store).await;
        index
            .save(&mut write, 2, &wide(&[0.0, 1.0, 0.0, 0.0]))
            .await
            .unwrap();
        write.commit().await.unwrap();

        assert!(count_keys(&store, epoch_prefix(&index, 0)).await >= 2);
        assert_eq!(count_keys(&store, epoch_prefix(&index, 1)).await, 0);
    })
    .unwrap();
}

/// IVF_FLAT's aux keyspace is a second full copy of the corpus, since a list
/// entry holds the vector rather than a small code, so leaking it on drop
/// would leak the whole corpus again rather than a handful of centroids.
/// `remove_all` must clear it completely once trained, not only while the
/// index is still a staging `Flat`.
#[test]
fn dropping_a_trained_ivfflat_index_removes_every_key() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let desc = IndexDescription {
            name: "by_embedding".to_string(),
            id: 9,
            fields: vec![IndexedFieldDescription {
                name: "embedding".to_string(),
                descending: false,
            }],
            unique: false,
            kind: None,
            auto_generated: false,
        }
        .as_vector(VectorIndexDescription {
            algorithm: VectorAlgorithm::IvfFlat,
            metric: DistanceMetric::Cosine,
            dimensions: DIMENSIONS,
            hnsw: None,
            ivfpq: None,
            ivfflat: Some(IvfFlatParams {
                nlist: 4,
                nprobe: 4,
                ..IvfFlatParams::default()
            }),
            ssg: None,
            diskann: None,
            maintenance: Default::default(),
            deferred: None,
        });
        let index = VectorIndex::try_new(COLLECTION, desc).expect("a valid IVF_FLAT description");

        let mut corpus = crate::support::Corpus::new(0x1F_1A7);
        let vectors = corpus.vectors(200, DIMENSIONS as usize);

        let mut write = txn(&store).await;
        for (i, vector) in vectors.iter().enumerate() {
            let widened: Vec<f64> = vector.iter().map(|x| *x as f64).collect();
            index
                .save(&mut write, i as u64 + 1, &wide(&widened))
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        assert_eq!(live_ids(&store, &index).await.len(), 200);

        // The index must actually have trained, or this test proves nothing about
        // the trained aux keyspace at all.
        let mut read = txn(&store).await;
        let kv = KvNodeStore::new(&mut read, COLLECTION, 9, 0);
        assert!(
            kv.get_aux(ivf::STATE, b"").await.unwrap().is_some(),
            "test setup: 200 documents must be enough to cross the training threshold"
        );

        let mut write = txn(&store).await;
        index.remove_all(&mut write).await.unwrap();
        write.commit().await.unwrap();

        assert!(live_ids(&store, &index).await.is_empty());
        let mut read = txn(&store).await;
        let kv = KvNodeStore::new(&mut read, COLLECTION, 9, 0);
        assert_eq!(kv.get_meta().await.unwrap(), None);
        assert!(
            kv.get_aux(ivf::STATE, b"").await.unwrap().is_none(),
            "the trained-state marker must go"
        );
        assert!(
            kv.get_aux(ivf::CENTROID, &0u32.to_be_bytes())
                .await
                .unwrap()
                .is_none(),
            "a centroid must go"
        );
        let mut list_entries = 0;
        kv.iterate_aux(ivf::LIST, b"", &mut |_, _| {
            list_entries += 1;
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(
            list_entries, 0,
            "the inverted lists, the full-vector copy, must go"
        );
    })
    .unwrap()
}

/// Out-of-range parameters are refused where the index is built, not silently
/// clamped and not discovered at query time.
#[test]
fn out_of_range_parameters_are_refused_at_construction() {
    let mut desc = description(DIMENSIONS);
    desc = desc.as_vector(VectorIndexDescription {
        hnsw: Some(HnswParams {
            m: 16,
            ef_construction: 1_000_000,
            ef_search: 64,
        }),
        ..vector_config(DIMENSIONS)
    });
    let err = VectorIndex::try_new(COLLECTION, desc).unwrap_err();
    assert!(
        err.to_string().contains("efConstruction"),
        "the error must name the parameter, got: {err}"
    );
}

#[test]
fn an_ordered_description_is_not_a_vector_index() {
    let desc = IndexDescription::new("by_name").with_field("name", false);
    assert!(VectorIndex::try_new(COLLECTION, desc).is_err());
}
