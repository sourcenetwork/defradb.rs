//! A database an earlier build wrote has no records of what uses its Blob
//! values. Opening it writes them, so the first sweep takes nothing in use.

use std::sync::Arc;

use db::{AutoCommitMutator, DB};
use defra_core::encryption::EncryptionConfig;
use defra_core::RequestContext;
use query::mutator::DocMutator;
use storage::corekv::{IterOptions, Store};
use storage::RegolithStore;

use super::blob_sweep::{
    bytes, create, inline, prune, read, recording, replace, sweep, SDL, WHOLE_VALUE,
};

const MARKER: &[u8] = b"s/migration/piece-uses/v1";
const RECORDS: [&[u8]; 2] = [b"s/blob/named/", b"s/blob/in/"];

async fn open(store: &Arc<RegolithStore>) -> Arc<DB> {
    Arc::new(DB::open_from_arc(Arc::clone(store)).await.unwrap())
}

async fn node() -> (Arc<RegolithStore>, Arc<DB>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = open(&store).await;
    db.add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    (store, db)
}

async fn keys_under(store: &RegolithStore, prefix: &[u8]) -> Vec<Vec<u8>> {
    let txn = store.new_txn(true).await.unwrap();
    let options = IterOptions::new()
        .with_prefix(prefix.to_vec())
        .with_keys_only(true);
    let mut iter = txn.iterator(options).await.unwrap();
    let mut keys = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        keys.push(pair.key.to_vec());
    }
    iter.close().await.unwrap();
    keys
}

async fn records(store: &RegolithStore) -> [Vec<Vec<u8>>; 2] {
    let [named, held] = RECORDS;
    let found = [
        keys_under(store, named).await,
        keys_under(store, held).await,
    ];
    assert!(found.iter().all(|keys| !keys.is_empty()), "{found:?}");
    found
}

/// Leaves the store as a build without the records would have.
async fn forget_uses(store: &RegolithStore) {
    let mut keys = records(store).await.concat();
    keys.push(MARKER.to_vec());
    delete(store, &keys).await;
}

async fn delete(store: &RegolithStore, keys: &[Vec<u8>]) {
    let mut txn = store.new_txn(false).await.unwrap();
    for key in keys {
        txn.delete(key).await.unwrap();
    }
    txn.commit().await.unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.upgrade")]
fn values_stored_without_records_stay_until_their_versions_go() {
    workers::block_on(async {
        let (store, db) = node().await;
        let id = create(&db, inline(&bytes(1))).await;
        replace(&db, &id, &bytes(2)).await;
        drop(db);
        forget_uses(&store).await;

        let db = open(&store).await;
        assert_eq!(sweep(&db).await.removed, 0, "both versions are kept");
        assert_eq!(read(&db, &id).await, bytes(2));

        prune(&db).await;
        assert_eq!(sweep(&db).await.removed, WHOLE_VALUE);
        assert_eq!(read(&db, &id).await, bytes(2));
        assert_eq!(keys_under(&store, MARKER).await.len(), 1);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.upgrade")]
fn an_encrypted_value_stored_without_records_stays() {
    workers::block_on(async {
        let (store, db) = node().await;
        let context = RequestContext::default().with_encryption(Some(EncryptionConfig {
            encrypt_doc: true,
            encrypt_fields: Vec::new(),
        }));
        AutoCommitMutator::new(Arc::clone(&db))
            .create_as(&context, "Recording", recording("talk", inline(&bytes(1))))
            .await
            .unwrap();
        drop(db);
        forget_uses(&store).await;

        let db = open(&store).await;
        assert_eq!(sweep(&db).await.removed, 0);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.upgrade")]
fn an_upgrade_that_stopped_part_way_is_done_again() {
    workers::block_on(async {
        let (store, db) = node().await;
        create(&db, inline(&bytes(1))).await;
        create(&db, inline(&bytes(2))).await;
        drop(db);
        let whole = records(&store).await;
        let mut lost: Vec<Vec<u8>> = whole
            .iter()
            .filter_map(|keys| keys.last().cloned())
            .collect();
        lost.push(MARKER.to_vec());
        delete(&store, &lost).await;
        assert_ne!(records(&store).await, whole);

        let db = open(&store).await;
        assert_eq!(records(&store).await, whole);
        assert_eq!(keys_under(&store, MARKER).await.len(), 1);
        assert_eq!(sweep(&db).await.removed, 0);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.upgrade")]
fn a_finished_upgrade_is_not_done_again() {
    workers::block_on(async {
        let (store, db) = node().await;
        create(&db, inline(&bytes(1))).await;
        drop(db);
        let recorded = records(&store).await.concat();
        delete(&store, &recorded).await;

        let _db = open(&store).await;
        for prefix in RECORDS {
            assert!(keys_under(&store, prefix).await.is_empty(), "{prefix:?}");
        }
    })
    .unwrap();
}
