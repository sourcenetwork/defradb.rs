//! `DbTxn::collection_id_from_indexes` reads every collection's version keys,
//! so a long version index is read in slices that let the worker run other
//! tasks between them.

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use storage::corekv::Key;
use storage::keys::systemstore::{CollectionNameKey, CollectionVersionKey};

use super::VERSION_SCAN_YIELD_EVERY;

/// Polls `future` to completion, returning its output and how many times it
/// yielded on the way.
fn run_counting_yields<F>(future: F) -> (F::Output, usize)
where
    F: Future,
{
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    let mut yields = 0;
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return (output, yields),
            Poll::Pending => yields += 1,
        }
    }
}

/// A database whose `Notes` is active at version `v1`, owned by collection
/// `notes`, beside `others` version keys of other collections.
fn db_with_version_keys(others: u32) -> crate::DB<storage::RegolithStore> {
    workers::block_on(async {
        let db = crate::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let store = txn.systemstore().unwrap();
        store
            .set(&CollectionNameKey::new("Notes").bytes(), b"v1")
            .await
            .unwrap();
        store
            .set(&CollectionVersionKey::new("notes", "v1").bytes(), b"")
            .await
            .unwrap();
        for n in 0..others {
            store
                .set(
                    &CollectionVersionKey::new(format!("other{n:05}"), "v2").bytes(),
                    b"",
                )
                .await
                .unwrap();
        }
        drop(store);
        txn.commit().await.unwrap();
        db
    })
    .unwrap()
}

#[test]
fn a_long_version_index_is_scanned_in_slices() {
    let slice = VERSION_SCAN_YIELD_EVERY;
    for (others, expected_yields) in [(slice - 2, 0), (3 * slice - 1, 3)] {
        let db = db_with_version_keys(others);
        let txn = workers::block_on(db.new_txn(true)).unwrap().unwrap();
        let (named, yields) = run_counting_yields(txn.collection_id_from_indexes("Notes"));
        assert_eq!(named.unwrap().as_deref(), Some("notes"));
        assert_eq!(
            yields,
            expected_yields,
            "{} version keys yield once per full slice of {slice}",
            others + 1
        );
    }
}
