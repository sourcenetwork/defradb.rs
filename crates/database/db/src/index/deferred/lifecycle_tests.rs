//! A reindex walk racing the drain, and a drop cleanup in pages.

use datastore::BasicTxn;
use document::{Document, NormalValue};
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use storage::corekv::IterOptions;
use storage::keys::{index_pending_log, index_position_prefix, IndexDataStoreKey, IndexedField};
use storage::RegolithStore;

use super::drain::tests::{create, increment, indexed, NAME};
use super::drain::{plan, Plan};
use super::kind::drain_index;
use crate::database::DB;
use crate::index::IndexManager;
use crate::owed::PageSize;

async fn keys(db: &DB<RegolithStore>, prefix: Vec<u8>) -> Vec<Vec<u8>> {
    let txn = BasicTxn::new(db.store().as_ref(), 0, true).await.unwrap();
    let mut iter = txn
        .datastore()
        .iterator(
            IterOptions::default()
                .with_prefix(prefix)
                .with_keys_only(true),
        )
        .await
        .unwrap();
    let mut keys = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        keys.push(pair.key);
    }
    iter.close().await.unwrap();
    keys
}

fn at(short_id: u32, index_id: u32, value: i64) -> Vec<u8> {
    IndexDataStoreKey::new(
        short_id,
        index_id,
        vec![IndexedField::ascending(NormalValue::Int(value))],
    )
    .try_bytes()
    .unwrap()
}

async fn drain(db: &DB<RegolithStore>, index_id: u32) {
    while drain_index(
        db,
        NAME,
        index_id,
        &RapidHashSet::new(),
        PageSize::default(),
    )
    .await
    .unwrap()
    .is_some_and(|drained| drained.progressed)
    {}
}

fn manager(db: &DB<RegolithStore>, short_id: u32) -> IndexManager {
    let collection = db.require_collection(NAME).unwrap();
    IndexManager::from_indexes(
        short_id,
        collection.schema(),
        collection.write_indexes(),
        collection.crdts(),
    )
    .unwrap()
}

/// The reindex's clear: the entries go and the records stay.
async fn clear(db: &DB<RegolithStore>, short_id: u32) {
    let txn = BasicTxn::new(db.store().as_ref(), 0, false).await.unwrap();
    manager(db, short_id)
        .get_index("by_count")
        .unwrap()
        .remove_page(&mut txn.datastore(), None, 1024)
        .await
        .unwrap();
    txn.commit().await.unwrap();
}

/// The walk's write of the one document at `count`, not yet committed.
async fn walk(db: &DB<RegolithStore>, short_id: u32, index_id: u32, count: i64) -> BasicTxn {
    let doc_short_id = only_record(db, short_id, index_id).await;
    let collection = db.require_collection(NAME).unwrap();
    let mut doc = Document::new(collection.schema_arc());
    doc.set("count", NormalValue::Int(count)).unwrap();
    let txn = BasicTxn::new(db.store().as_ref(), 0, false).await.unwrap();
    manager(db, short_id)
        .reindex_document(
            &txn.datastore(),
            &txn.systemstore(),
            doc_short_id,
            &doc,
            collection.schema(),
            &RapidHashMap::default(),
        )
        .await
        .unwrap();
    txn
}

async fn only_record(db: &DB<RegolithStore>, short_id: u32, index_id: u32) -> u64 {
    let records = keys(db, index_position_prefix(short_id, index_id)).await;
    let [record] = records.as_slice() else {
        panic!("one document, one record: {records:?}");
    };
    u64::from_be_bytes(record[record.len() - 8..].try_into().unwrap())
}

/// Clear, a drain moves the entry, another increment, then the walk: the
/// entry the drain wrote goes with the walk.
#[test]
fn a_walk_after_a_drain_leaves_no_orphan() {
    workers::block_on(async {
        let (db, short_id, index_id) = indexed().await;
        let id = create(&db, 5).await;
        clear(&db, short_id).await;
        increment(&db, &id).await;
        drain(&db, index_id).await;
        assert_eq!(keys(&db, at(short_id, index_id, 6)).await.len(), 1);
        increment(&db, &id).await;

        walk(&db, short_id, index_id, 7)
            .await
            .commit()
            .await
            .unwrap();
        drain(&db, index_id).await;

        assert!(keys(&db, at(short_id, index_id, 6)).await.is_empty());
        assert_eq!(keys(&db, at(short_id, index_id, 7)).await.len(), 1);
    })
    .unwrap();
}

/// A drain that moves the record while the walk is open makes the walk run
/// again: both put the record, so the walk's put conflicts.
#[test]
fn a_walk_that_read_a_moved_record_does_not_commit() {
    workers::block_on(async {
        let (db, short_id, index_id) = indexed().await;
        let id = create(&db, 5).await;
        clear(&db, short_id).await;
        increment(&db, &id).await;
        drain(&db, index_id).await;

        let walking = walk(&db, short_id, index_id, 6).await;
        increment(&db, &id).await;
        drain(&db, index_id).await;

        assert!(walking.commit().await.is_err());
    })
    .unwrap();
}

/// A drain that moves the record to where the walk puts it does not make
/// the walk run again, and leaves nothing behind.
#[test]
fn a_walk_that_lands_where_the_drain_moved_the_entry_commits() {
    workers::block_on(async {
        let (db, short_id, index_id) = indexed().await;
        let id = create(&db, 5).await;
        clear(&db, short_id).await;
        increment(&db, &id).await;
        drain(&db, index_id).await;

        let walking = walk(&db, short_id, index_id, 7).await;
        increment(&db, &id).await;
        drain(&db, index_id).await;
        walking
            .commit()
            .await
            .expect("the record already holds what the walk puts");

        assert!(keys(&db, at(short_id, index_id, 6)).await.is_empty());
        assert_eq!(keys(&db, at(short_id, index_id, 7)).await.len(), 1);
    })
    .unwrap();
}

/// Each drop page truncates at most its limit of log entries and the next
/// one carries on after it.
#[test]
fn a_drop_page_truncates_at_most_its_limit() {
    workers::block_on(async {
        let (db, short_id, index_id) = indexed().await;
        let id = create(&db, 0).await;
        for _ in 0..3 {
            increment(&db, &id).await;
        }
        drain(&db, index_id).await;
        for _ in 0..5 {
            increment(&db, &id).await;
        }
        let log = index_pending_log(short_id, index_id)
            .entry_prefix()
            .to_vec();

        let mut after = None;
        let mut left = Vec::new();
        loop {
            let txn = BasicTxn::new(db.store().as_ref(), 0, false).await.unwrap();
            let (removed, last) = super::remove_page(
                &txn.datastore(),
                short_id,
                index_id,
                after.as_deref(),
                2,
                None,
            )
            .await
            .unwrap();
            txn.commit().await.unwrap();
            left.push(keys(&db, log.clone()).await.len());
            if removed < 2 {
                break;
            }
            after = last;
        }

        assert_eq!(left, [3, 1, 0]);
        assert!(keys(&db, index_position_prefix(short_id, index_id))
            .await
            .is_empty());
    })
    .unwrap();
}

/// Full pages of live records and log rows must not hide later stale work.
/// The sweep leaves surviving work at its original positions, and the
/// fixture's only drain is the one explicitly run below.
#[test]
#[mantra_macros::req_test("defra.collection.truncate.deferred_indexes")]
fn cleanup_keeps_a_surviving_documents_deferred_work() {
    workers::block_on(async {
        let (db, short_id, index_id) = indexed().await;
        let first = create(&db, 10).await;
        let second = create(&db, 20).await;
        let third = create(&db, 30).await;
        let victim = create(&db, 40).await;
        for id in [&first, &second, &victim, &third, &victim] {
            increment(&db, id).await;
        }

        let log = index_pending_log(short_id, index_id);
        let records = keys(&db, index_position_prefix(short_id, index_id)).await;
        assert_eq!(records.len(), 4);
        let pending: [_; 5] = keys(&db, log.entry_prefix().to_vec())
            .await
            .try_into()
            .expect("five pending increments");
        let collection = db.require_collection(NAME).unwrap();

        // This is the document-body removal that precedes the metadata
        // sweep; it leaves the victim's deferred work for that sweep.
        let txn = BasicTxn::new(db.store().as_ref(), 0, false).await.unwrap();
        let victim = collection
            .resolve_doc_short_id(&txn.systemstore(), &victim)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            records[3],
            storage::keys::index_position_key(short_id, index_id, victim)
        );
        txn.datastore()
            .delete(&collection.doc_key(victim))
            .await
            .unwrap();
        txn.commit().await.unwrap();

        // Both kinds of page can be full with nothing to remove. The
        // exclusive cursor still has to reach the stale work behind them.
        let mut after = None;
        for (count, expected) in [
            (2, &records[1]),
            (2, &records[3]),
            (2, &pending[1]),
            (2, &pending[3]),
            (1, &pending[4]),
        ] {
            let txn = BasicTxn::new(db.store().as_ref(), 0, false).await.unwrap();
            let (visited, last) = super::remove_page(
                &txn.datastore(),
                short_id,
                index_id,
                after.as_deref(),
                2,
                Some(collection.collection_id()),
            )
            .await
            .unwrap();
            txn.commit().await.unwrap();
            assert_eq!((visited, last.as_ref()), (count, Some(expected)));
            after = last;
        }
        assert_eq!(
            keys(&db, index_position_prefix(short_id, index_id))
                .await
                .as_slice(),
            &records[..3]
        );
        let [first_row, second_row, _, third_row, _] = pending;
        let surviving = [first_row, second_row, third_row];
        assert_eq!(keys(&db, log.entry_prefix().to_vec()).await, surviving);

        let page = plan(&db, short_id, index_id, PageSize::of(4))
            .await
            .unwrap()
            .expect("surviving increments are owed");
        let [first_at, second_at, third_at] = surviving
            .each_ref()
            .map(|key| crate::owed::position(key).unwrap());
        assert_eq!(page.runs(), [first_at..=second_at, third_at..=third_at]);
        let skip = RapidHashSet::from_iter(page.docs);
        let worked = drain_index(&db, NAME, index_id, &skip, PageSize::of(4))
            .await
            .unwrap()
            .expect("surviving increments are owed");
        assert!(!worked.progressed);
        assert_eq!(keys(&db, log.entry_prefix().to_vec()).await, surviving);

        drain(&db, index_id).await;
        for (before, after) in [(10, 11), (20, 21), (30, 31)] {
            assert!(keys(&db, at(short_id, index_id, before)).await.is_empty());
            assert_eq!(keys(&db, at(short_id, index_id, after)).await.len(), 1);
        }
        assert!(keys(&db, log.entry_prefix().to_vec()).await.is_empty());
    })
    .unwrap();
}

/// Cleanup can leave a gap in the log. A page's plan then holds only the rows
/// it read, in one run per contiguous stretch: counting positions as dense
/// would claim progress and ask to truncate rows nobody read.
#[test]
fn cleanup_gaps_do_not_make_a_short_drain_report_progress() {
    workers::block_on(async {
        let (db, short_id, index_id) = indexed().await;
        let id = create(&db, 0).await;
        for _ in 0..3 {
            increment(&db, &id).await;
        }
        let log = index_pending_log(short_id, index_id);
        assert_eq!(keys(&db, log.entry_prefix().to_vec()).await.len(), 3);

        // One page of two entries reads the oldest two rows, and only those
        // are its runs.
        let page = plan(&db, short_id, index_id, PageSize::of(2))
            .await
            .unwrap()
            .expect("three rows are owed");
        assert_eq!(page.entries(), 2);
        let runs = page.runs();
        assert_eq!(runs.len(), 1, "the oldest two rows are contiguous");
        assert_eq!(runs[0], page.positions[0]..=page.positions[1]);

        // A gap splits the runs: nothing crosses the removed position.
        let (first, second) = (page.positions[0], page.positions[1]);
        let gapped = Plan {
            size: PageSize::of(2),
            positions: vec![first, second + 2],
            docs: page.docs.clone(),
        };
        let runs = gapped.runs();
        assert_eq!(runs.len(), 2, "a removed position splits the run");
        assert_eq!(runs[0], first..=first);
        assert_eq!(runs[1], second + 2..=second + 2);
    })
    .unwrap();
}

/// A gap does not let a drain claim progress it did not make: a page whose
/// surviving entries are all skipped must report no work, not re-append them
/// as if it had read more rows.
#[test]
fn a_gapped_page_of_skipped_entries_reports_no_progress() {
    workers::block_on(async {
        let (db, short_id, index_id) = indexed().await;
        let first = create(&db, 0).await;
        let second = create(&db, 1).await;
        let third = create(&db, 2).await;
        for id in [&first, &second, &third] {
            increment(&db, id).await;
        }
        let log = index_pending_log(short_id, index_id);
        assert_eq!(keys(&db, log.entry_prefix().to_vec()).await.len(), 3);

        // Remove the middle entry, leaving a gap the cleanup path can create.
        // The items (document ids) are what a drain skips by.
        let txn = BasicTxn::new(db.store().as_ref(), 0, true).await.unwrap();
        let mut entries: Vec<(u64, u64)> = Vec::new();
        let mut iter = txn
            .datastore()
            .iterator(IterOptions::default().with_prefix(log.entry_prefix().to_vec()))
            .await
            .unwrap();
        while let Some(pair) = iter.next().await.unwrap() {
            entries.push((
                crate::owed::position(&pair.key).unwrap(),
                u64::from_be_bytes(<[u8; 8]>::try_from(&pair.value[..]).unwrap()),
            ));
        }
        iter.close().await.unwrap();
        drop(txn);
        entries.sort_unstable();
        assert_eq!(entries.len(), 3);
        let middle = entries[1].0;
        let items: [u64; 2] = [entries[0].1, entries[2].1];
        let txn = BasicTxn::new(db.store().as_ref(), 0, false).await.unwrap();
        txn.datastore()
            .truncate_log(&log, middle..=middle)
            .await
            .unwrap();
        txn.commit().await.unwrap();

        // Both remaining items fail to move, and the page has room for three:
        // nothing was done, so nothing may be reported as progress.
        let worked = drain_index(
            &db,
            NAME,
            index_id,
            &RapidHashSet::from_iter(items),
            PageSize::of(3),
        )
        .await
        .unwrap()
        .expect("the log is not empty");
        assert!(!worked.progressed, "nothing moved, so nothing progressed");
        let mut remaining: Vec<u64> = keys(&db, log.entry_prefix().to_vec())
            .await
            .into_iter()
            .map(|key| crate::owed::position(&key).unwrap())
            .collect();
        let mut expected = vec![entries[0].0, entries[2].0];
        expected.sort_unstable();
        remaining.sort_unstable();
        assert_eq!(
            remaining, expected,
            "the two surviving rows stay at their own positions"
        );
    })
    .unwrap();
}
