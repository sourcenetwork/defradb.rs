use super::SweepPage;
use crate::index::pages::PAGE_ITEMS;
use crate::DB;
use defra_core::view_block::GroupingId;
use storage::corekv::{IterOptions, Key};
use storage::keys::datastore::ViewCacheKey;
use storage::keys::view::{ViewEntryCountKey, ViewGroupHeadKey, ViewPositionKey, ViewTreeRootKey};
use storage::RegolithStore;
use views::generation::{self, row_place, Generation, RowPlace};

const VIEW: u32 = 7;
const OTHER_VIEW: u32 = 300;

fn generation(id: u64) -> Generation {
    Generation {
        id,
        version_id: "bafy-view".into(),
        role: views::role::ViewRole::Maintains,
        sources: Vec::new(),
    }
}

fn rows(count: usize) -> Vec<Vec<u8>> {
    (0..count).map(|row| vec![row as u8; 8]).collect()
}

async fn open() -> DB {
    DB::open(RegolithStore::in_memory().unwrap()).await.unwrap()
}

/// Builds `view` whole into `id` and serves it, keeping no view-level tree,
/// as a refresh in one transaction does.
async fn refresh(db: &DB, view: u32, id: u64, count: usize) {
    let txn = db.new_txn(false).await.unwrap();
    views::replace_cache_rows(
        &txn.headstore().unwrap(),
        &txn.datastore().unwrap(),
        view,
        "View",
        generation(id),
        schema::ViewStorage::Dagless,
        &rows(count),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
}

/// Starts a build of `view` in `id` and writes `count` rows into it.
async fn start(db: &DB, view: u32, id: u64, count: usize) {
    let txn = db.new_txn(false).await.unwrap();
    generation::start_build(&txn.headstore().unwrap(), view, generation(id))
        .await
        .unwrap();
    txn.commit().await.unwrap();
    let txn = db.new_txn(false).await.unwrap();
    generation::write_page(
        &txn.headstore().unwrap(),
        &txn.datastore().unwrap(),
        view,
        "View",
        id,
        0,
        &rows(count),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
}

/// Sweeps to the end with pages of at most `size` steps.
async fn sweep(db: &DB, size: usize) -> usize {
    let (mut after, mut removed) = (None, 0);
    loop {
        let mut size = size;
        let page = db.run_page(SweepPage { after }, &mut size).await.unwrap();
        removed += page.removed;
        if page.exhausted {
            return removed;
        }
        after = page.last;
    }
}

/// How many rows each generation of `view` holds, by generation.
async fn generations(db: &DB, view: u32) -> Vec<(Option<u64>, usize)> {
    let txn = db.new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let mut iter = datastore
        .iterator(
            IterOptions::new()
                .with_prefix(ViewCacheKey::collection_prefix(view))
                .with_keys_only(true),
        )
        .await
        .unwrap();
    let mut counts: Vec<(Option<u64>, usize)> = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        let generation = row_place(&pair.key).unwrap().generation;
        match counts.last_mut() {
            Some((last, count)) if *last == generation => *count += 1,
            _ => counts.push((generation, 1)),
        }
    }
    iter.close().await.unwrap();
    counts
}

#[test]
#[mantra_macros::req_test("defra.view.gc.replaced_output")]
fn refreshes_leave_only_the_served_generation() {
    workers::block_on(async {
        let db = open().await;
        for id in 1..=4 {
            refresh(&db, VIEW, id, 10).await;
        }
        assert_eq!(generations(&db, VIEW).await.len(), 4);
        assert_eq!(sweep(&db, PAGE_ITEMS).await, 30);
        assert_eq!(generations(&db, VIEW).await, vec![(Some(4), 10)]);
        assert_eq!(sweep(&db, PAGE_ITEMS).await, 0);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.gc.replaced_output")]
fn an_abandoned_build_is_swept_and_a_running_one_is_spared() {
    workers::block_on(async {
        let db = open().await;
        refresh(&db, VIEW, 1, 3).await;
        start(&db, VIEW, 2, 5).await;
        assert_eq!(sweep(&db, PAGE_ITEMS).await, 0);
        assert_eq!(
            generations(&db, VIEW).await,
            vec![(Some(1), 3), (Some(2), 5)]
        );

        // The latest activation wins: the build in 2 is abandoned for 3.
        start(&db, VIEW, 3, 4).await;
        assert_eq!(sweep(&db, PAGE_ITEMS).await, 5);
        assert_eq!(
            generations(&db, VIEW).await,
            vec![(Some(1), 3), (Some(3), 4)]
        );

        let txn = db.new_txn(false).await.unwrap();
        generation::abandon_build(&txn.headstore().unwrap(), VIEW, false)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        assert_eq!(sweep(&db, PAGE_ITEMS).await, 4);
        assert_eq!(generations(&db, VIEW).await, vec![(Some(1), 3)]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.gc.replaced_output")]
fn small_pages_resume_where_the_last_one_stopped() {
    workers::block_on(async {
        let db = open().await;
        refresh(&db, VIEW, 1, 7).await;
        refresh(&db, OTHER_VIEW, 2, 4).await;
        refresh(&db, VIEW, 3, 6).await;
        refresh(&db, OTHER_VIEW, 4, 2).await;
        refresh(&db, VIEW, 5, 1).await;
        assert_eq!(sweep(&db, 1).await, 7 + 4 + 6);
        assert_eq!(generations(&db, VIEW).await, vec![(Some(5), 1)]);
        assert_eq!(generations(&db, OTHER_VIEW).await, vec![(Some(4), 2)]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.gc.replaced_output")]
fn rows_stored_before_generations_are_swept() {
    workers::block_on(async {
        let db = open().await;
        refresh(&db, VIEW, 1, 2).await;
        let mut legacy = ViewCacheKey::collection_prefix(VIEW);
        legacy = storage::keys::utils::encode_uvarint_ascending(legacy, 1);
        let txn = db.new_txn(false).await.unwrap();
        txn.datastore().unwrap().set(&legacy, b"{}").await.unwrap();
        txn.commit().await.unwrap();
        assert_eq!(
            row_place(&legacy),
            Some(RowPlace {
                view: VIEW,
                generation: None
            })
        );
        assert_eq!(sweep(&db, PAGE_ITEMS).await, 1);
        assert_eq!(generations(&db, VIEW).await, vec![(Some(1), 2)]);
    })
    .unwrap();
}

/// Writes the local keys a generation holds: two groups' heads and
/// positions, and its entry count.
async fn write_local_keys(db: &DB, view: u32, id: u64) {
    let txn = db.new_txn(false).await.unwrap();
    let (headstore, datastore) = (txn.headstore().unwrap(), txn.datastore().unwrap());
    for group in [GroupingId([1; 32]), GroupingId([2; 32])] {
        let head = ViewGroupHeadKey::new(view, id, group).bytes();
        headstore.set(&head, b"head").await.unwrap();
        let position = ViewPositionKey::new(view, id, group, 0).bytes();
        datastore.set(&position, b"item").await.unwrap();
    }
    let count = ViewEntryCountKey::new(view, id).bytes();
    headstore.set(&count, b"2").await.unwrap();
    let root = ViewTreeRootKey::new(view, id).bytes();
    headstore.set(&root, b"").await.unwrap();
    drop((headstore, datastore));
    txn.commit().await.unwrap();
}

/// The generations whose local keys of each family are left, in key order:
/// positions, group heads, entry counts, tree roots.
async fn local_generations(db: &DB) -> [Vec<(u32, u64)>; 4] {
    let txn = db.new_txn(true).await.unwrap();
    let (headstore, datastore) = (txn.headstore().unwrap(), txn.datastore().unwrap());
    let keys = |store: datastore::NamespaceView, prefix: &'static [u8]| async move {
        let options = IterOptions::new()
            .with_prefix(prefix.to_vec())
            .with_keys_only(true);
        let mut iter = store.iterator(options).await.unwrap();
        let mut keys = Vec::new();
        while let Some(pair) = iter.next().await.unwrap() {
            keys.push(pair.key.to_vec());
        }
        iter.close().await.unwrap();
        keys
    };
    let mut positions: Vec<(u32, u64)> = keys(datastore, ViewPositionKey::START)
        .await
        .iter()
        .map(|key| ViewPositionKey::parse(key).unwrap())
        .map(|key| (key.view_collection, key.generation))
        .collect();
    let mut heads: Vec<(u32, u64)> = keys(headstore.clone(), ViewGroupHeadKey::START)
        .await
        .iter()
        .map(|key| ViewGroupHeadKey::parse(key).unwrap())
        .map(|key| (key.view_collection, key.generation))
        .collect();
    let counts: Vec<(u32, u64)> = keys(headstore.clone(), ViewEntryCountKey::START)
        .await
        .iter()
        .map(|key| ViewEntryCountKey::parse(key).unwrap())
        .map(|key| (key.view_collection, key.generation))
        .collect();
    let roots: Vec<(u32, u64)> = keys(headstore, ViewTreeRootKey::START)
        .await
        .iter()
        .map(|key| ViewTreeRootKey::parse(key).unwrap())
        .map(|key| (key.view_collection, key.generation))
        .collect();
    positions.dedup();
    heads.dedup();
    [positions, heads, counts, roots]
}

#[test]
#[mantra_macros::req_test("defra.view.gc.replaced_output")]
fn a_swept_generation_takes_its_local_keys_with_it() {
    workers::block_on(async {
        let db = open().await;
        for (view, id) in [(VIEW, 1), (OTHER_VIEW, 2), (VIEW, 3), (OTHER_VIEW, 4)] {
            refresh(&db, view, id, 2).await;
            write_local_keys(&db, view, id).await;
        }
        start(&db, VIEW, 5, 1).await;
        write_local_keys(&db, VIEW, 5).await;
        let kept = vec![(VIEW, 3), (VIEW, 5), (OTHER_VIEW, 4)];
        assert_eq!(sweep(&db, 1).await, 2 * 2 + 2 * (2 + 2 + 1 + 1));
        assert_eq!(
            local_generations(&db).await,
            [kept.clone(), kept.clone(), kept.clone(), kept]
        );
        assert_eq!(sweep(&db, PAGE_ITEMS).await, 0);
    })
    .unwrap();
}

#[test]
fn a_row_key_names_its_view_and_generation() {
    let key = ViewCacheKey::new(OTHER_VIEW, u64::MAX, 3).bytes();
    assert_eq!(
        row_place(&key),
        Some(RowPlace {
            view: OTHER_VIEW,
            generation: Some(u64::MAX)
        })
    );
    assert_eq!(row_place(&ViewCacheKey::view_cache_prefix()), None);
    assert_eq!(row_place(b"/collection/vj/1/2/3"), None);
}
