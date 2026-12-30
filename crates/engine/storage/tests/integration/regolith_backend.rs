//! The shared backend conformance suite, run against regolith.
//!
//! These tests belonged to every backend the tree used to carry. regolith is
//! the only one now, so it is the only thing that can hold the contract they
//! describe: read-your-writes, iterator direction and bounds, seek, callback
//! ordering, and behaviour under concurrent transactions.

use std::sync::Arc;
use storage::RegolithStore;

async fn store() -> RegolithStore {
    RegolithStore::in_memory().expect("in-memory regolith store")
}

async fn arc_store() -> Arc<RegolithStore> {
    Arc::new(store().await)
}

storage::generate_backend_tests!(store);
storage::generate_backend_concurrency_tests!(arc_store);
storage::generate_backend_dropable_tests!(store);

/// Adding Defra's background-error listener must preserve caller listeners.
#[test]
fn caller_listener_receives_transaction_conflicts() {
    workers::block_on(async {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use storage::corekv::{Reader, Store, Writer};
        use storage::RegolithStoreOptions;

        #[derive(Default)]
        struct Conflicts(AtomicUsize);

        impl regolith::EventListener for Conflicts {
            fn on_conflict(&self, _: &regolith::Conflict) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let listener = Arc::new(Conflicts::default());
        let mut options = RegolithStoreOptions::memory();
        options.engine = options.engine.add_listener(listener.clone());
        let store = RegolithStore::open_with_options("listener-test", options).unwrap();

        let mut first = store.new_txn(false).await.unwrap();
        let mut second = store.new_txn(false).await.unwrap();
        assert!(first.get(b"claim").await.unwrap().is_none());
        assert!(second.get(b"claim").await.unwrap().is_none());
        first.set(b"claim", b"first").await.unwrap();
        second.set(b"claim", b"second").await.unwrap();
        first.commit().await.unwrap();
        let error = second.commit().await.unwrap_err();
        let storage::Error::TxnConflictDetails(conflict) = error else {
            panic!("Regolith validation conflicts should preserve safe reason metadata");
        };
        assert_eq!(conflict.access, regolith::Access::Read);
        assert_eq!(conflict.winning_write, regolith::WriteKind::Put);
        assert!(conflict.latest_seq > conflict.observed_seq);
        assert_eq!(listener.0.load(Ordering::Relaxed), 1);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.pending")]
fn pending_appends_are_private_and_ordered_per_log() {
    workers::block_on(async {
        use storage::corekv::{AppendLog, Reader, Store, Txn, Writer};

        async fn assert_only_seed(view: &dyn Txn, a: &AppendLog, b: &AppendLog) {
            assert_eq!(
                view.get(&a.entry_key(1)).await.unwrap().as_deref(),
                Some(&b"seed"[..])
            );
            assert_eq!(
                view.get(a.head_key()).await.unwrap().as_deref(),
                Some(&1u64.to_be_bytes()[..])
            );
            assert!(view.get(b.head_key()).await.unwrap().is_none());
            for key in [a.entry_key(2), a.entry_key(3), b.entry_key(1)] {
                assert!(view.get(&key).await.unwrap().is_none());
            }
        }

        let store = store().await;
        let a = AppendLog::new(b"s/arrival/a/head".to_vec(), b"s/arrival/a/row/".to_vec());
        let b = AppendLog::new(b"s/arrival/b/head".to_vec(), b"s/arrival/b/row/".to_vec());
        let mut seed = store.new_txn(false).await.unwrap();
        seed.append(&a, b"seed", None).await.unwrap();
        seed.commit().await.unwrap();

        for commit in [false, true] {
            let mut writer = store.new_txn(false).await.unwrap();
            writer.append(&a, b"one", None).await.unwrap();
            writer.append(&b, b"other", None).await.unwrap();
            writer.append(&a, b"two", None).await.unwrap();

            let reader = store.new_txn(true).await.unwrap();
            assert_eq!(writer.appended(&a).await.unwrap(), [*b"one", *b"two"]);
            assert_eq!(writer.appended(&b).await.unwrap(), [*b"other"]);
            assert!(reader.appended(&a).await.unwrap().is_empty());
            assert!(reader.appended(&b).await.unwrap().is_empty());
            assert_only_seed(writer.as_ref(), &a, &b).await;
            assert_only_seed(reader.as_ref(), &a, &b).await;

            if commit {
                writer.commit().await.unwrap();
            } else {
                writer.discard();
                let after = store.new_txn(true).await.unwrap();
                assert_only_seed(after.as_ref(), &a, &b).await;
            }
        }

        let after = store.new_txn(true).await.unwrap();
        for (log, entries) in [
            (&a, &[&b"seed"[..], b"one", b"two"][..]),
            (&b, &[&b"other"[..]][..]),
        ] {
            assert!(after.appended(log).await.unwrap().is_empty());
            assert_eq!(
                after.get(log.head_key()).await.unwrap().as_deref(),
                Some(&(entries.len() as u64).to_be_bytes()[..])
            );
            for (index, entry) in entries.iter().enumerate() {
                let key = log.entry_key(index as u64 + 1);
                assert_eq!(after.get(&key).await.unwrap().as_deref(), Some(*entry));
            }
        }
    })
    .unwrap()
}
