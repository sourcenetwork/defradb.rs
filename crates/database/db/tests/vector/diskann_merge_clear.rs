//! A merge and a paged clear of the same build: a reindex's clear and an index
//! drop both remove a DiskANN index a page of keys at a time, in key order,
//! with no other guard. Once the first page commits no merge of that build
//! commits, and nothing a merge wrote outlives the clear. A truncate instead
//! moves the index to the next epoch and clears the old one afterwards, so a
//! clear may first finish a retired build, or find the index moved between two
//! of its pages.

use std::sync::Arc;

use schema::{
    DistanceMetric, IndexDescription, IndexedFieldDescription, VectorAlgorithm,
    VectorIndexDescription,
};
use storage::corekv::{IterOptions, Reader, Store};
use storage::index::CollectionIndex;
use storage::keys::datastore::{vector_epoch_prefix, vector_pending_log};
use storage::RegolithStore;

use crate::diskann_engine::{corpus, params, DIMENSIONS};
use crate::diskann_streaming::{fresh, merge_due, value};
use db::index::vector::engine::diskann::{CodeCaches, MergePlan};
use db::index::vector::index::{VectorIndex, LIVE_EPOCH};
use db::index::vector::rebuild_task::report_merge_failure;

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

/// An index on a node whose caches hold its quantizer and codes.
fn empty() -> (RegolithStore, VectorIndex) {
    let store = RegolithStore::in_memory().unwrap();
    let caches = Arc::new(CodeCaches::default());
    let index = VectorIndex::try_new(COLLECTION, description())
        .unwrap()
        .with_code_caches(&caches);
    (store, index)
}

/// A merged graph, with two inserts pending, and the merge planned for them.
async fn planned() -> (RegolithStore, VectorIndex, MergePlan) {
    let (store, index) = empty();
    let plan = fill(&store, &index).await;
    (store, index, plan)
}

/// Trains and merges the live build, leaves two inserts pending and plans
/// their merge.
async fn fill(store: &RegolithStore, index: &VectorIndex) -> MergePlan {
    let (vectors, _) = corpus();
    let mut write = store.new_txn(false).await.unwrap();
    for (i, vector) in vectors.iter().enumerate() {
        index
            .save(&mut write, FIRST + i as u64, &value(vector))
            .await
            .unwrap();
    }
    write.commit().await.unwrap();
    while merge_due(store, index).await {}

    let mut write = store.new_txn(false).await.unwrap();
    for id in [LOW, 9_000] {
        index
            .save(&mut write, id, &value(&fresh(id)))
            .await
            .unwrap();
    }
    write.commit().await.unwrap();
    plan(store, index).await
}

/// A truncate's switch: the index reads and writes the next epoch from here
/// on, and the one before waits to be cleared.
async fn switch(store: &RegolithStore, index: &VectorIndex) {
    let mut txn = store.new_txn(false).await.unwrap();
    assert!(index.begin_epoch_cleanup(&mut txn).await.unwrap());
    txn.commit().await.unwrap();
}

/// Clears the retired epoch, a page at a time.
async fn clean_up(store: &RegolithStore, index: &VectorIndex) {
    loop {
        let mut txn = store.new_txn(false).await.unwrap();
        let done = index.cleanup_page(&mut txn, 256).await.unwrap();
        txn.commit().await.unwrap();
        if done {
            break;
        }
    }
}

/// Every graph key and pending entry the build of `epoch` holds.
async fn held(store: &RegolithStore, epoch: u32) -> usize {
    let read = store.new_txn(true).await.unwrap();
    let log = vector_pending_log(COLLECTION, INDEX_ID, epoch);
    let mut left = 0;
    for prefix in [
        vector_epoch_prefix(COLLECTION, INDEX_ID, epoch),
        log.entry_prefix().to_vec(),
    ] {
        let options = IterOptions::default()
            .with_prefix(prefix)
            .with_keys_only(true);
        let mut keys = read.iterator(options).await.unwrap();
        while keys.next().await.unwrap().is_some() {
            left += 1;
        }
        keys.close().await.unwrap();
    }
    left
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

/// The rest of the clear, from `after`.
async fn finish(store: &RegolithStore, index: &VectorIndex, mut after: Option<Vec<u8>>) {
    loop {
        let (removed, last) = page(store, index, after.as_deref(), 256).await;
        after = last.or(after);
        if removed < 256 {
            break;
        }
    }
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
            finish(&store, &index, after).await;

            let error = committed.expect_err("the merge read a build being cleared");
            assert!(error.to_string().contains("onflict"), "got: {error}");
            let left = held(&store, LIVE_EPOCH).await;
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
            finish(&store, &index, after).await;

            assert!(merged.is_err(), "page of {limit}: the merge committed");
            let left = held(&store, LIVE_EPOCH).await;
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
            finish(&store, &index, after).await;
            let left = held(&store, LIVE_EPOCH).await;
            assert_eq!(left, 0, "page of {limit}: keys outlived the clear");
        }
    })
    .unwrap()
}

/// The merge read which epoch is live, so a truncate that moves it first
/// makes the merge conflict: the sweep counts a `conflict`, and nothing was
/// written into the retired build.
#[test]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_failure_visible")]
fn a_merge_under_way_when_a_truncate_moves_the_index_is_a_conflict() {
    workers::block_on(async {
        let (store, index, plan) = planned().await;
        let mut write = store.new_txn(false).await.unwrap();
        index.merge(&mut write, plan).await.unwrap();

        switch(&store, &index).await;
        let committed = write.commit().await;

        let error = committed.expect_err("the merge read the epoch the truncate moved");
        let error = db::error::Error::from(error);
        let reason = report_merge_failure("Item", "by_embedding", &error, false);
        assert_eq!(reason, "conflict", "got: {error}");
        clean_up(&store, &index).await;
        assert_eq!(held(&store, LIVE_EPOCH).await, 0);
    })
    .unwrap()
}

/// A merge that commits while a truncate's switch is not yet committed lands
/// in the epoch being retired, and is cleared with it.
#[test]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
fn a_merge_that_commits_before_a_switch_is_cleared_with_the_retired_epoch() {
    workers::block_on(async {
        let (store, index, plan) = planned().await;
        let mut truncate = store.new_txn(false).await.unwrap();
        assert!(index.begin_epoch_cleanup(&mut truncate).await.unwrap());

        let mut write = store.new_txn(false).await.unwrap();
        index.merge(&mut write, plan).await.unwrap();
        write.commit().await.unwrap();
        truncate.commit().await.unwrap();

        clean_up(&store, &index).await;
        assert_eq!(held(&store, LIVE_EPOCH).await, 0);
    })
    .unwrap()
}

/// A merged build behind a retired one still to clear, its merge planned, and
/// the page size whose first page of the build has one key left of it. With
/// `extra` zero a page first ends with the retired build's last key, so the
/// build's first page is the next; with one, a single page does both. The
/// retired build is only a few pending inserts: all it does is take up a page.
async fn behind_a_retired_build(extra: usize) -> (RegolithStore, VectorIndex, MergePlan, usize) {
    let (store, index) = empty();
    let mut write = store.new_txn(false).await.unwrap();
    for id in 1..=3 {
        index
            .save(&mut write, id, &value(&fresh(id)))
            .await
            .unwrap();
    }
    write.commit().await.unwrap();
    switch(&store, &index).await;
    let plan = fill(&store, &index).await;
    let retired = held(&store, LIVE_EPOCH).await;
    assert!(retired > 0, "there is a retired build to clear");
    if extra > 0 {
        return (store, index, plan, retired + extra);
    }
    let live = held(&store, LIVE_EPOCH + 1).await;
    let removed = page(&store, &index, None, retired).await;
    assert_eq!(removed, (retired, None));
    assert_eq!(held(&store, LIVE_EPOCH + 1).await, live);
    (store, index, plan, 1)
}

/// Nothing of either build outlives the clear.
async fn assert_both_cleared(store: &RegolithStore) {
    for epoch in [LIVE_EPOCH, LIVE_EPOCH + 1] {
        assert_eq!(
            held(store, epoch).await,
            0,
            "epoch {epoch} outlived the clear"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
fn a_merge_under_way_when_a_clear_reaches_the_live_build_does_not_commit() {
    workers::block_on(async {
        for extra in [0, 1] {
            let (store, index, plan, limit) = behind_a_retired_build(extra).await;
            let mut write = store.new_txn(false).await.unwrap();
            index.merge(&mut write, plan).await.unwrap();

            let (_, after) = page(&store, &index, None, limit).await;
            let committed = write.commit().await;

            let error = committed.expect_err("the merge read a build being cleared");
            assert!(error.to_string().contains("onflict"), "got: {error}");
            finish(&store, &index, after).await;
            assert_both_cleared(&store).await;
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
fn the_first_page_of_a_live_build_behind_a_retired_one_runs_again_under_a_merge() {
    workers::block_on(async {
        for extra in [0, 1] {
            let (store, index, plan, limit) = behind_a_retired_build(extra).await;
            let mut clear = store.new_txn(false).await.unwrap();
            index.remove_page(&mut clear, None, limit).await.unwrap();

            let mut write = store.new_txn(false).await.unwrap();
            index.merge(&mut write, plan).await.unwrap();
            write
                .commit()
                .await
                .expect("nothing was committed before it");

            clear
                .commit()
                .await
                .expect_err("the page is the build's first: it runs again");
            finish(&store, &index, None).await;
            assert_both_cleared(&store).await;
        }
    })
    .unwrap()
}

/// A truncate that moves the index between two pages of a clear leaves the
/// clear holding a position in the retired build. The next page is the first
/// of the new one, and runs again under a merge of it as any first page does.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
fn a_clear_resumed_after_a_switch_takes_the_new_build_from_its_first_page() {
    workers::block_on(async {
        let (store, index, _) = planned().await;
        let (_, after) = page(&store, &index, None, 1).await;
        assert!(after.is_some());
        switch(&store, &index).await;
        let plan = fill(&store, &index).await;

        // Room for the rest of the retired build and one key of the new one, so
        // the page removes nothing the merge writes: only its reads can make it
        // run again.
        let rest = held(&store, LIVE_EPOCH).await;
        let mut clear = store.new_txn(false).await.unwrap();
        let (removed, _) = index
            .remove_page(&mut clear, after.as_deref(), rest + 1)
            .await
            .unwrap();
        assert_eq!(removed, rest + 1);
        let mut write = store.new_txn(false).await.unwrap();
        index.merge(&mut write, plan).await.unwrap();
        write
            .commit()
            .await
            .expect("nothing was committed before it");

        clear
            .commit()
            .await
            .expect_err("the page is the new build's first: it runs again");
        finish(&store, &index, None).await;
        assert_both_cleared(&store).await;
    })
    .unwrap()
}
