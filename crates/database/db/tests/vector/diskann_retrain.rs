//! What a node keeps in memory of a DiskANN index belongs to the build that
//! wrote it. A reindex clears and trains again, a truncate moves the index to a
//! new epoch, and either starts the graph generations over, so a generation
//! alone names nothing: searches take no code, of the graph or of the pending
//! list, from the build before.

use std::sync::Arc;

use schema::{
    DistanceMetric, IndexDescription, IndexedFieldDescription, VectorAlgorithm,
    VectorIndexDescription,
};
use storage::corekv::Store;
use storage::index::CollectionIndex;
use storage::RegolithStore;

use crate::diskann_engine::{corpus, params, DIMENSIONS};
use crate::diskann_streaming::{merge_due, value};
use db::index::vector::budget::MemoryBudget;
use db::index::vector::engine::diskann::{CodeCaches, Coded, TRAIN_THRESHOLD};
use db::index::vector::index::VectorIndex;
use db::index::vector::store::NodeId;

const COLLECTION: u32 = 43;
const INDEX_ID: u32 = 4;

fn description() -> IndexDescription {
    IndexDescription {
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
        algorithm: VectorAlgorithm::DiskAnn,
        metric: DistanceMetric::Cosine,
        dimensions: DIMENSIONS as u32,
        hnsw: None,
        ivfpq: None,
        ivfflat: None,
        ssg: None,
        diskann: Some(schema::DiskAnnParams {
            r: params().r,
            l_build: params().l_build,
            l_search: params().l_search,
            m: params().m,
            resident_codes: true,
            ..Default::default()
        }),
        maintenance: Default::default(),
        deferred: None,
    })
}

/// Saves `vectors` as documents 1, 2, and so on, in one commit.
async fn save_all(store: &RegolithStore, index: &VectorIndex, vectors: &[Vec<f32>]) {
    let mut write = store.new_txn(false).await.unwrap();
    for (i, vector) in vectors.iter().enumerate() {
        index
            .save(&mut write, i as u64 + 1, &value(vector))
            .await
            .unwrap();
    }
    write.commit().await.unwrap();
}

/// What the node holds after a search of the index: the code of every
/// document, and the pending list as the searches' copy holds it.
#[derive(Debug, PartialEq)]
struct Held {
    codes: Vec<Option<Coded>>,
    pending: Vec<(u64, Vec<u8>)>,
}

async fn held(store: &RegolithStore, index: &VectorIndex, caches: &CodeCaches) -> Held {
    let (_, queries) = corpus();
    let mut read = store.new_txn(true).await.unwrap();
    index
        .search(&mut read, &queries[0], 10, None)
        .await
        .unwrap();
    read.discard();

    let cache = caches.get(COLLECTION, INDEX_ID);
    let codes = (1..=corpus().0.len() as u64)
        .map(|id| cache.get(NodeId(id)))
        .collect();
    let copy = cache.pending.load();
    let mut pending = Vec::new();
    if let Some(tag) = copy.tag() {
        copy.for_each_latest_through(tag.position, params().m as usize, |id, code: &[u8]| {
            pending.push((id.0, code.to_vec()));
        });
    }
    pending.sort();
    Held { codes, pending }
}

/// The index is cleared as a truncate clears it and built again over other
/// vectors, under the same document IDs. Whatever generation the first build
/// reached, the node then holds what a node that never saw it holds.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_search_after_a_rebuild_takes_nothing_from_the_training_before() {
    workers::block_on(async {
        for merges in [0, 1] {
            let store = RegolithStore::in_memory().unwrap();
            let caches = Arc::new(CodeCaches::default());
            let index = VectorIndex::try_new(COLLECTION, description())
                .unwrap()
                .with_code_caches(&caches);
            let (vectors, _) = corpus();
            save_all(&store, &index, &vectors).await;
            for _ in 0..merges {
                assert!(merge_due(&store, &index).await);
            }
            let first = held(&store, &index, &caches).await;
            assert!(first.codes.iter().flatten().count() > 1_000);

            let mut write = store.new_txn(false).await.unwrap();
            index.remove_all(&mut write).await.unwrap();
            write.commit().await.unwrap();
            // Fewer past the training threshold than before, so entries of the
            // first build's pending list have no successor in this one.
            let rebuilt: Vec<_> = vectors
                .iter()
                .rev()
                .take(TRAIN_THRESHOLD as usize + 50)
                .cloned()
                .collect();
            save_all(&store, &index, &rebuilt).await;
            for _ in 0..merges {
                assert!(merge_due(&store, &index).await);
            }

            let shared = held(&store, &index, &caches).await;
            let alone = Arc::new(CodeCaches::default());
            let unshared = VectorIndex::try_new(COLLECTION, description())
                .unwrap()
                .with_code_caches(&alone);
            let expected = held(&store, &unshared, &alone).await;
            let stale = shared
                .codes
                .iter()
                .zip(&expected.codes)
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(stale, 0, "{merges} merges: codes of the first build");
            assert_eq!(
                shared.pending.len(),
                expected.pending.len(),
                "{merges} merges: pending entries"
            );
            assert!(shared == expected, "{merges} merges: pending codes");
        }
    })
    .unwrap()
}

/// A search that read the index before a clear may publish its pending copy
/// after the rebuild's searches loaded the new codes, so no reload clears it
/// again. The next search of the new build neither ranks by that copy nor
/// keeps it: whether the old build is at the new one's generation or past it,
/// the new one's copy takes its place.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_copy_of_the_training_before_published_late_is_replaced_not_used() {
    workers::block_on(async {
        // Past it first: there a publish that compared generations across
        // trainings would refuse the new build's copy and keep the old one.
        for merges in [1, 0] {
            let store = RegolithStore::in_memory().unwrap();
            let caches = Arc::new(CodeCaches::default());
            let index = VectorIndex::try_new(COLLECTION, description())
                .unwrap()
                .with_code_caches(&caches);
            let (vectors, _) = corpus();
            save_all(&store, &index, &vectors).await;
            for _ in 0..merges {
                assert!(merge_due(&store, &index).await);
            }
            held(&store, &index, &caches).await;
            let cache = caches.get(COLLECTION, INDEX_ID);
            let late = cache.pending.load();
            let before = late.tag().expect("the first build's search kept a copy");

            let mut write = store.new_txn(false).await.unwrap();
            index.remove_all(&mut write).await.unwrap();
            write.commit().await.unwrap();
            let rebuilt: Vec<_> = vectors
                .iter()
                .rev()
                .take(TRAIN_THRESHOLD as usize + 50)
                .cloned()
                .collect();
            save_all(&store, &index, &rebuilt).await;
            held(&store, &index, &caches).await;
            cache.publish_pending(late);
            assert_eq!(
                cache.pending.load().tag(),
                Some(before),
                "{merges} merges: the late copy is published"
            );

            let shared = held(&store, &index, &caches).await;
            let alone = Arc::new(CodeCaches::default());
            let unshared = VectorIndex::try_new(COLLECTION, description())
                .unwrap()
                .with_code_caches(&alone);
            let expected = held(&store, &unshared, &alone).await;
            assert_eq!(
                shared.pending.len(),
                expected.pending.len(),
                "{merges} merges: pending entries"
            );
            assert!(shared == expected, "{merges} merges: pending codes");
            let after = cache.pending.load().tag().expect("a copy is kept");
            assert_ne!(
                after.version.training, before.version.training,
                "{merges} merges: the first build's copy is still there"
            );
        }
    })
    .unwrap()
}

/// A truncate moves the index to a new epoch. The codes and pending copy of
/// the retired build are held until the new build's first search loads its
/// own, which gives their room back: the node then holds what one that never
/// saw the retired build holds.
#[test]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
fn a_search_of_a_new_epoch_gives_the_retired_builds_room_back() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let budget = MemoryBudget::new(64 << 20);
        let caches = Arc::new(CodeCaches::new(budget.clone()));
        let index = VectorIndex::try_new(COLLECTION, description())
            .unwrap()
            .with_code_caches(&caches);
        let (vectors, _) = corpus();
        save_all(&store, &index, &vectors).await;
        held(&store, &index, &caches).await;
        let retired = budget.used();

        let mut write = store.new_txn(false).await.unwrap();
        assert!(index.begin_epoch_cleanup(&mut write).await.unwrap());
        write.commit().await.unwrap();
        let rebuilt: Vec<_> = vectors
            .iter()
            .rev()
            .take(TRAIN_THRESHOLD as usize + 50)
            .cloned()
            .collect();
        save_all(&store, &index, &rebuilt).await;
        held(&store, &index, &caches).await;
        kovan::flush();

        let alone_budget = MemoryBudget::new(64 << 20);
        let alone = Arc::new(CodeCaches::new(alone_budget.clone()));
        let unshared = VectorIndex::try_new(COLLECTION, description())
            .unwrap()
            .with_code_caches(&alone);
        held(&store, &unshared, &alone).await;
        assert!(alone_budget.used() < retired, "the new build is smaller");
        assert_eq!(budget.used(), alone_budget.used());
    })
    .unwrap()
}
