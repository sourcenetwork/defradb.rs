//! A merge and a paged clear of the same build: a reindex's clear and an index
//! drop both remove a DiskANN index a page of keys at a time, in key order,
//! with no other guard. Once the first page commits no merge of that build
//! commits, and nothing a merge wrote outlives the clear.

use std::sync::Arc;

use schema::{
    DistanceMetric, IndexDescription, IndexedFieldDescription, VectorAlgorithm,
    VectorIndexDescription,
};
use storage::corekv::Store;
use storage::index::CollectionIndex;
use storage::RegolithStore;

use crate::diskann_engine::{corpus, params, DIMENSIONS};
use crate::diskann_streaming::{fresh, merge_due, value};
use db::index::vector::engine::diskann::{CodeCaches, MergePlan};
use db::index::vector::index::{VectorIndex, LIVE_EPOCH};
use db::index::vector::store::{KvNodeStore, VectorNodeStore};

const COLLECTION: u32 = 44;
const INDEX_ID: u32 = 4;

/// The documents the graph holds start here, so a later one can be below all
/// of them: its code is a key a clear has already passed.
const FIRST: u64 = 1_000;
const LOW: u64 = 5;

/// The first page's size: a reindex clear with one key left of its batch
/// budget, and an index drop's page.
const PAGES: [usize; 2] = [1, 256];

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

/// A merged graph on a node whose caches hold its quantizer and codes, with two
/// inserts pending, and the merge planned for them.
async fn planned() -> (RegolithStore, VectorIndex, MergePlan) {
    let store = RegolithStore::in_memory().unwrap();
    let caches = Arc::new(CodeCaches::default());
    let index = VectorIndex::try_new(COLLECTION, description())
        .unwrap()
        .with_code_caches(&caches);
    let (vectors, _) = corpus();
    let mut write = store.new_txn(false).await.unwrap();
    for (i, vector) in vectors.iter().enumerate() {
        index
            .save(&mut write, FIRST + i as u64, &value(vector))
            .await
            .unwrap();
    }
    write.commit().await.unwrap();
    while merge_due(&store, &index).await {}

    let mut write = store.new_txn(false).await.unwrap();
    for id in [LOW, 9_000] {
        index
            .save(&mut write, id, &value(&fresh(id)))
            .await
            .unwrap();
    }
    write.commit().await.unwrap();
    let plan = plan(&store, &index).await;
    (store, index, plan)
}

async fn plan(store: &RegolithStore, index: &VectorIndex) -> MergePlan {
    let mut snapshot = store.new_txn(true).await.unwrap();
    let plan = index.merge_plan(&mut snapshot).await.unwrap().unwrap();
    snapshot.discard();
    plan
}

/// One page of the clear, committed; what it removed up to.
async fn page(
    store: &RegolithStore,
    index: &VectorIndex,
    after: Option<&[u8]>,
    limit: usize,
) -> (usize, Option<Vec<u8>>) {
    let mut txn = store.new_txn(false).await.unwrap();
    let removed = index.remove_page(&mut txn, after, limit).await.unwrap();
    txn.commit().await.unwrap();
    removed
}

/// The rest of the clear, from `after`, and what the build still holds then.
async fn finish(store: &RegolithStore, index: &VectorIndex, mut after: Option<Vec<u8>>) -> usize {
    loop {
        let (removed, last) = page(store, index, after.as_deref(), 256).await;
        after = last.or(after);
        if removed < 256 {
            break;
        }
    }
    let mut read = store.new_txn(true).await.unwrap();
    let nodes = KvNodeStore::new(&mut read, COLLECTION, INDEX_ID, LIVE_EPOCH);
    let mut left = 0;
    for kind in 0..=u8::MAX {
        nodes
            .iterate_aux(kind, b"", &mut |_, _| {
                left += 1;
                Ok(())
            })
            .await
            .unwrap();
    }
    left
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_under_way_when_a_clear_takes_its_first_page_does_not_commit() {
    workers::block_on(async {
        for limit in PAGES {
            let (store, index, plan) = planned().await;
            let mut write = store.new_txn(false).await.unwrap();
            index.merge(&mut write, plan).await.unwrap();

            let (_, after) = page(&store, &index, None, limit).await;
            let committed = write.commit().await;
            let left = finish(&store, &index, after).await;

            let error = committed.expect_err("the merge read a build being cleared");
            assert!(error.to_string().contains("onflict"), "got: {error}");
            assert_eq!(left, 0, "page of {limit}: keys outlived the clear");
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_that_starts_after_the_first_page_of_a_clear_does_not_commit() {
    workers::block_on(async {
        for limit in PAGES {
            let (store, index, _) = planned().await;
            let (_, after) = page(&store, &index, None, limit).await;

            let plan = plan(&store, &index).await;
            let mut write = store.new_txn(false).await.unwrap();
            let merged = match index.merge(&mut write, plan).await {
                Ok(_) => write.commit().await.map_err(db::index::error::Error::from),
                Err(error) => {
                    write.discard();
                    Err(error)
                }
            };
            let left = finish(&store, &index, after).await;

            assert!(merged.is_err(), "page of {limit}: the merge committed");
            assert_eq!(left, 0, "page of {limit}: keys outlived the clear");
        }
    })
    .unwrap()
}

/// The page read the build before the merge committed, so it removes nothing
/// the merge added: it has to run again.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_first_page_a_merge_commits_under_runs_again() {
    workers::block_on(async {
        for limit in PAGES {
            let (store, index, plan) = planned().await;
            let mut clear = store.new_txn(false).await.unwrap();
            let (_, mut after) = index.remove_page(&mut clear, None, limit).await.unwrap();

            let mut write = store.new_txn(false).await.unwrap();
            index.merge(&mut write, plan).await.unwrap();
            write
                .commit()
                .await
                .expect("nothing was committed before it");

            if clear.commit().await.is_err() {
                after = page(&store, &index, None, limit).await.1;
            }
            assert_eq!(
                finish(&store, &index, after).await,
                0,
                "page of {limit}: keys outlived the clear"
            );
        }
    })
    .unwrap()
}
