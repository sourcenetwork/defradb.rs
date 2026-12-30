//! The shared backend conformance suite, run against regolith.
//!
//! These tests belonged to every backend the tree used to carry. regolith is
//! the only one now, so it is the only thing that can hold the contract they
//! describe: read-your-writes, iterator direction and bounds, seek, callback
//! ordering, and behaviour under concurrent transactions.

use regolith::sync::SegQueue;
use std::sync::Arc;
use storage::corekv::{OnAbort, OnCommit, Reader, Store, Txn, Writer};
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

type Effects = Arc<SegQueue<(&'static str, &'static str)>>;

fn register_callbacks(txn: &mut dyn Txn, effects: &Effects, level: &'static str) {
    let before = effects.clone();
    txn.before_commit(Box::new(move || {
        before.push((level, "before"));
        Ok(())
    }));
    let committed = effects.clone();
    txn.on_commit(OnCommit::Sync(Box::new(move || {
        committed.push((level, "commit"));
    })))
    .unwrap();
    let aborted = effects.clone();
    txn.on_abort(OnAbort::Sync(Box::new(move || {
        aborted.push((level, "abort"));
    })));
}

async fn assert_writes(txn: &dyn Txn, expected: &[&str]) {
    for level in ["baseline", "outer", "inner"] {
        assert_eq!(
            txn.get(level.as_bytes()).await.unwrap().as_deref(),
            expected.contains(&level).then_some(level.as_bytes()),
            "{level}"
        );
    }
}

async fn nested_writes(store: &RegolithStore, effects: &Effects) -> Box<dyn Txn> {
    let mut txn = store.new_txn(false).await.unwrap();
    for (level, count) in [("baseline", 3), ("outer", 6), ("inner", 9)] {
        if level != "baseline" {
            txn.set_savepoint().unwrap();
        }
        txn.set(level.as_bytes(), level.as_bytes()).await.unwrap();
        register_callbacks(txn.as_mut(), effects, level);
        assert_eq!(txn.callback_count(), count);
    }
    assert_writes(txn.as_ref(), &["baseline", "outer", "inner"]).await;
    txn
}

#[test]
#[mantra_macros::req_test("defra.txn.savepoint_outer_rollback")]
fn outer_rollback_undoes_released_inner_writes_and_callbacks() {
    workers::block_on(async {
        let store = store().await;
        let effects = Effects::default();
        let mut txn = nested_writes(&store, &effects).await;

        txn.release_savepoint().unwrap();
        assert_eq!(txn.callback_count(), 9);
        assert_writes(txn.as_ref(), &["baseline", "outer", "inner"]).await;
        txn.rollback_to_savepoint().unwrap();
        assert_eq!(txn.callback_count(), 3);
        assert_writes(txn.as_ref(), &["baseline"]).await;
        assert!(effects.is_empty());

        txn.commit().await.unwrap();
        assert_eq!(effects.pop(), Some(("baseline", "before")));
        assert_eq!(effects.pop(), Some(("baseline", "commit")));
        assert!(effects.is_empty());
        let reader = store.new_txn(true).await.unwrap();
        assert_writes(reader.as_ref(), &["baseline"]).await;
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.txn.savepoint_inner_rollback")]
fn outer_release_keeps_surviving_writes_and_abort_callbacks() {
    workers::block_on(async {
        let store = store().await;
        let effects = Effects::default();
        let mut txn = nested_writes(&store, &effects).await;

        txn.rollback_to_savepoint().unwrap();
        assert_eq!(txn.callback_count(), 6);
        assert_writes(txn.as_ref(), &["baseline", "outer"]).await;
        txn.release_savepoint().unwrap();
        assert_eq!(txn.callback_count(), 6);
        assert_writes(txn.as_ref(), &["baseline", "outer"]).await;
        assert!(effects.is_empty());

        txn.discard();
        assert_eq!(effects.pop(), Some(("baseline", "abort")));
        assert_eq!(effects.pop(), Some(("outer", "abort")));
        assert!(effects.is_empty());
        let reader = store.new_txn(true).await.unwrap();
        assert_writes(reader.as_ref(), &[]).await;
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.txn.savepoint_read_only")]
fn read_only_savepoint_refusal_preserves_callbacks() {
    workers::block_on(async {
        let store = store().await;
        let effects = Effects::default();
        let mut txn = store.new_txn(true).await.unwrap();
        register_callbacks(txn.as_mut(), &effects, "snapshot");
        assert_eq!(txn.callback_count(), 3);

        assert!(matches!(
            txn.set_savepoint(),
            Err(storage::Error::ReadOnlyTxn)
        ));
        assert_eq!(txn.callback_count(), 3);
        assert!(effects.is_empty());
        txn.discard();
        assert_eq!(effects.pop(), Some(("snapshot", "abort")));
        assert!(effects.is_empty());
    })
    .unwrap()
}

/// Adding Defra's background-error listener must preserve caller listeners.
#[test]
fn caller_listener_receives_transaction_conflicts() {
    workers::block_on(async {
        use std::sync::atomic::{AtomicUsize, Ordering};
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
