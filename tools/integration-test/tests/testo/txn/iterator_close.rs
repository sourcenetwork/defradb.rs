use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use storage::corekv::{IterOptions, OnAbort, OnCommit, Store, TxnCallback};
use storage::RegolithStore;

fn count(counter: &Arc<AtomicUsize>) -> TxnCallback {
    let counter = Arc::clone(counter);
    Box::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    })
}

#[derive(Clone, Copy, Debug)]
enum Handles {
    Closed,
    Dropped,
    Open,
    OtherOpen,
}

#[test]
#[mantra_macros::req_test("defra.txn.iterator_close")]
fn only_open_iterators_prevent_commit() {
    workers::block_on(async {
        for case in [
            Handles::Closed,
            Handles::Dropped,
            Handles::Open,
            Handles::OtherOpen,
        ] {
            let store = RegolithStore::in_memory().unwrap();
            let mut txn = store.new_txn(false).await.unwrap();
            txn.set(b"key", b"value").await.unwrap();
            let commits = Arc::new(AtomicUsize::new(0));
            let aborts = Arc::new(AtomicUsize::new(0));
            txn.on_commit(OnCommit::Sync(count(&commits))).unwrap();
            txn.on_abort(OnAbort::Sync(count(&aborts)));

            let mut iter = txn.iterator(IterOptions::new()).await.unwrap();
            assert!(iter.is_valid());
            assert!(iter.seek(b"key").await.unwrap());
            let other = if matches!(case, Handles::OtherOpen) {
                Some(txn.iterator(IterOptions::new()).await.unwrap())
            } else {
                None
            };
            match case {
                Handles::Closed | Handles::OtherOpen => {
                    iter.close().await.unwrap();
                    iter.close().await.unwrap();
                    assert!(!iter.is_valid());
                    for error in [
                        iter.next().await.unwrap_err(),
                        iter.next_page(1, 10, &mut Vec::new()).await.unwrap_err(),
                    ] {
                        assert_eq!(error.to_string(), "iterator error: iterator is closed");
                    }
                    assert_eq!(
                        iter.seek(b"key").await.unwrap_err().to_string(),
                        "iterator error: seek on a closed iterator"
                    );
                    assert_eq!(
                        iter.reset().await.unwrap_err().to_string(),
                        "iterator error: reset on a closed iterator"
                    );
                }
                Handles::Dropped => drop(iter),
                Handles::Open => {}
            }

            let result = txn.commit().await;
            let published = matches!(case, Handles::Closed | Handles::Dropped);
            if published {
                result.unwrap();
            } else {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "cannot commit while an iterator opened from this transaction is still open"
                );
            }
            drop(other);
            assert_eq!(commits.load(Ordering::SeqCst), usize::from(published));
            assert_eq!(aborts.load(Ordering::SeqCst), usize::from(!published));
            let reader = store.new_txn(true).await.unwrap();
            assert_eq!(
                reader.get(b"key").await.unwrap().as_deref(),
                published.then_some(b"value".as_slice()),
                "{case:?}"
            );
        }
    })
    .unwrap();
}
