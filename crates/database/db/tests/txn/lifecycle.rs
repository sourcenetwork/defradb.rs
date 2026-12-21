//! Tests for DbTxn struct.

use crate::common::fixture::new_txn;
use bytes::Bytes;
use datastore::BasicTxn;
use db::collection::require_persisted_collection_short_id;
use db::txn::DbTxn;
use db::{Error, DB};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use storage::corekv::{self, Key, OnAbort, OnCommit, Store};
use storage::keys::systemstore::CollectionID;
use storage::keys::systemstore::CollectionIDSequenceKey;
use storage::RegolithStore;

fn new_explicit_txn(basic_txn: BasicTxn) -> DbTxn {
    DbTxn::new_explicit(basic_txn)
}

#[test]
fn test_db_txn_basic() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_txn(basic_txn);

        assert_eq!(txn.id().unwrap(), 1);
        assert!(!txn.is_readonly().unwrap());
        assert!(!txn.is_explicit());
    })
    .unwrap()
}

#[test]
fn test_db_txn_explicit() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_explicit_txn(basic_txn);

        assert!(txn.is_explicit());
    })
    .unwrap()
}

#[test]
fn test_db_txn_make_explicit() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let mut txn = new_txn(basic_txn);

        assert!(!txn.is_explicit());
        txn.make_explicit();
        assert!(txn.is_explicit());
    })
    .unwrap()
}

#[test]
fn test_db_txn_write_and_commit() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_txn(basic_txn);

        // Write data
        txn.datastore()
            .unwrap()
            .set(b"key", b"value")
            .await
            .unwrap();

        // Commit
        txn.commit().await.unwrap();

        // Verify data persisted
        let basic_txn = BasicTxn::new(&*store, 2, true).await.unwrap();
        let txn = new_txn(basic_txn);
        let value = txn.datastore().unwrap().get(b"key").await.unwrap();
        assert_eq!(value, Some(Bytes::from_static(b"value")));
    })
    .unwrap()
}

#[test]
fn test_db_txn_write_and_discard() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_txn(basic_txn);

        // Write data
        txn.datastore()
            .unwrap()
            .set(b"key", b"value")
            .await
            .unwrap();

        // Discard
        txn.discard().unwrap();

        // Verify data NOT persisted
        let basic_txn = BasicTxn::new(&*store, 2, true).await.unwrap();
        let txn = new_txn(basic_txn);
        let value = txn.datastore().unwrap().get(b"key").await.unwrap();
        assert_eq!(value, None);
    })
    .unwrap()
}

#[test]
fn test_db_txn_force_commit() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_explicit_txn(basic_txn);

        // Write data
        txn.datastore()
            .unwrap()
            .set(b"key", b"value")
            .await
            .unwrap();

        // Force commit even though explicit
        txn.force_commit().await.unwrap();

        // Verify data persisted
        let basic_txn = BasicTxn::new(&*store, 2, true).await.unwrap();
        let txn = new_txn(basic_txn);
        let value = txn.datastore().unwrap().get(b"key").await.unwrap();
        assert_eq!(value, Some(Bytes::from_static(b"value")));
    })
    .unwrap()
}

// Negative tests for error conditions

#[test]
fn test_db_txn_explicit_commit_returns_error() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_explicit_txn(basic_txn);

        // Commit on explicit transaction should return error
        let result = txn.commit().await;
        assert!(matches!(result, Err(Error::ExplicitTxnMustUseForce)));
    })
    .unwrap()
}

#[test]
fn test_db_txn_explicit_discard_returns_error() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_explicit_txn(basic_txn);

        // Discard on explicit transaction should return error
        let result = txn.discard();
        assert!(matches!(result, Err(Error::ExplicitTxnMustUseForce)));
    })
    .unwrap()
}

#[test]
fn test_db_txn_force_discard() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_explicit_txn(basic_txn);

        // Write data
        txn.datastore()
            .unwrap()
            .set(b"key", b"value")
            .await
            .unwrap();

        // Force discard even though explicit
        txn.force_discard().unwrap();

        // Verify data NOT persisted
        let basic_txn = BasicTxn::new(&*store, 2, true).await.unwrap();
        let txn = new_txn(basic_txn);
        let value = txn.datastore().unwrap().get(b"key").await.unwrap();
        assert_eq!(value, None);
    })
    .unwrap()
}

#[test]
fn test_db_txn_accessor_returns_all_stores() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_txn(basic_txn);

        // All accessor methods should succeed on active transaction
        assert!(txn.blockstore().is_ok());
        assert!(txn.datastore().is_ok());
        assert!(txn.encstore().is_ok());
        assert!(txn.headstore().is_ok());
        assert!(txn.peerstore().is_ok());
        assert!(txn.systemstore().is_ok());
        assert!(txn.rootstore().is_ok());
    })
    .unwrap()
}

// Transaction state and callback tests

#[test]
fn test_db_txn_callbacks_executed_on_commit() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_txn(basic_txn);

        let success_called = Arc::new(AtomicBool::new(false));
        let success_clone = success_called.clone();
        txn.on_commit(OnCommit::Sync(Box::new(move || {
            success_clone.store(true, Ordering::SeqCst);
        })))
        .unwrap();

        txn.commit().await.unwrap();
        assert!(success_called.load(Ordering::SeqCst));
    })
    .unwrap()
}

#[test]
fn test_db_txn_callbacks_executed_on_discard() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_txn(basic_txn);

        let discard_called = Arc::new(AtomicBool::new(false));
        let discard_clone = discard_called.clone();
        txn.on_abort(OnAbort::Sync(Box::new(move || {
            discard_clone.store(true, Ordering::SeqCst);
        })))
        .unwrap();

        txn.discard().unwrap();
        assert!(discard_called.load(Ordering::SeqCst));
    })
    .unwrap()
}

#[test]
fn test_db_txn_readonly_cannot_write() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, true).await.unwrap();
        let txn = new_txn(basic_txn);

        assert!(txn.is_readonly().unwrap());

        // Attempting to write should fail
        let result = txn.datastore().unwrap().set(b"key", b"value").await;
        assert!(result.is_err());
    })
    .unwrap()
}

#[test]
fn test_db_txn_id_increments() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());

        let basic_txn1 = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn1 = new_txn(basic_txn1);
        assert_eq!(txn1.id().unwrap(), 1);

        let basic_txn2 = BasicTxn::new(&*store, 2, false).await.unwrap();
        let txn2 = new_txn(basic_txn2);
        assert_eq!(txn2.id().unwrap(), 2);

        let basic_txn3 = BasicTxn::new(&*store, 100, false).await.unwrap();
        let txn3 = new_txn(basic_txn3);
        assert_eq!(txn3.id().unwrap(), 100);
    })
    .unwrap()
}

#[test]
fn collection_roots_for_distinct_ids_commit_from_the_same_snapshot() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let first = db.new_txn(false).await.unwrap();
        let second = db.new_txn(false).await.unwrap();
        let a = db
            .ensure_persisted_collection_short_id(&first.systemstore().unwrap(), "a")
            .await
            .unwrap();
        let b = db
            .ensure_persisted_collection_short_id(&second.systemstore().unwrap(), "b")
            .await
            .unwrap();
        assert_ne!(a, b);
        second.commit().await.unwrap();
        first.commit().await.unwrap();

        let read = db.new_txn(true).await.unwrap();
        let system = read.systemstore().unwrap();
        assert_eq!(
            require_persisted_collection_short_id(&system, "a")
                .await
                .unwrap(),
            a
        );
        assert_eq!(
            require_persisted_collection_short_id(&system, "b")
                .await
                .unwrap(),
            b
        );
        assert!(system
            .get(&CollectionIDSequenceKey.bytes())
            .await
            .unwrap()
            .is_none());
    })
    .unwrap()
}

#[test]
fn collection_roots_still_conflict_on_the_same_mapping() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let first = db.new_txn(false).await.unwrap();
        let second = db.new_txn(false).await.unwrap();
        let a = db
            .ensure_persisted_collection_short_id(&first.systemstore().unwrap(), "a")
            .await
            .unwrap();
        let lost = db
            .ensure_persisted_collection_short_id(&second.systemstore().unwrap(), "a")
            .await
            .unwrap();
        first.commit().await.unwrap();
        assert!(second.commit().await.unwrap_err().is_txn_conflict());

        let retry = db.new_txn(false).await.unwrap();
        let system = retry.systemstore().unwrap();
        assert_eq!(
            db.ensure_persisted_collection_short_id(&system, "a")
                .await
                .unwrap(),
            a
        );
        let b = db
            .ensure_persisted_collection_short_id(&system, "b")
            .await
            .unwrap();
        assert!(b > lost);
        drop(system);
        retry.commit().await.unwrap();
    })
    .unwrap()
}

#[test]
fn collection_roots_preserve_legacy_high_water_across_reopen() {
    workers::block_on(async {
        for (counter, mapped) in [
            (Some(40u32.to_be_bytes().as_slice()), 7u32),
            (Some(40u64.to_be_bytes().as_slice()), 7),
            (Some(2u32.to_be_bytes().as_slice()), 40),
            (Some(2u64.to_be_bytes().as_slice()), 40),
            (None, 40),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let open = || RegolithStore::open(dir.path()).unwrap();
            let db = DB::new(open()).unwrap();
            let legacy = db.new_txn(false).await.unwrap();
            let system = legacy.systemstore().unwrap();
            if let Some(counter) = counter {
                system
                    .set(&CollectionIDSequenceKey.bytes(), counter)
                    .await
                    .unwrap();
            }
            system
                .set(
                    &CollectionID::new("old").bytes(),
                    mapped.to_string().as_bytes(),
                )
                .await
                .unwrap();
            drop(system);
            legacy.commit().await.unwrap();
            db.close().await.unwrap();
            drop(db);

            let db = DB::open(open()).await.unwrap();
            let first = db.new_txn(false).await.unwrap();
            let system = first.systemstore().unwrap();
            assert_eq!(
                db.ensure_persisted_collection_short_id(&system, "old")
                    .await
                    .unwrap(),
                mapped
            );
            let a = db
                .ensure_persisted_collection_short_id(&system, "a")
                .await
                .unwrap();
            assert_eq!(a, 41);
            system
                .delete(&CollectionID::new("a").bytes())
                .await
                .unwrap();
            drop(system);
            first.commit().await.unwrap();
            db.close().await.unwrap();
            drop(db);

            let db = DB::open(open()).await.unwrap();
            let second = db.new_txn(false).await.unwrap();
            let system = second.systemstore().unwrap();
            let b = db
                .ensure_persisted_collection_short_id(&system, "b")
                .await
                .unwrap();
            assert!(b > a);
            assert_eq!(
                system
                    .get(&CollectionIDSequenceKey.bytes())
                    .await
                    .unwrap()
                    .as_deref(),
                counter
            );
        }
    })
    .unwrap()
}

async fn write_legacy_counter(db: &DB, counter: &[u8]) {
    let legacy = db.new_txn(false).await.unwrap();
    legacy
        .systemstore()
        .unwrap()
        .set(&CollectionIDSequenceKey.bytes(), counter)
        .await
        .unwrap();
    legacy.commit().await.unwrap();
}

async fn allocate_root(db: &DB, id: &str) -> db::Result<u32> {
    let txn = db.new_txn(false).await?;
    let root = db
        .ensure_persisted_collection_short_id(&txn.systemstore()?, id)
        .await?;
    txn.commit().await?;
    Ok(root)
}

#[test]
fn collection_roots_retry_after_an_invalid_legacy_counter_is_repaired() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        for (counter, reason) in [
            (
                b"bad".as_slice(),
                "invalid persisted collection short-ID sequence",
            ),
            (
                (1u64 << 32).to_be_bytes().as_slice(),
                "4294967296 exceeds u32::MAX",
            ),
            (
                u64::MAX.to_be_bytes().as_slice(),
                "18446744073709551615 exceeds u32::MAX",
            ),
        ] {
            write_legacy_counter(&db, counter).await;
            let error = allocate_root(&db, "a").await.unwrap_err();
            assert!(error.to_string().contains(reason), "{error}");
        }

        write_legacy_counter(&db, &40u64.to_be_bytes()).await;
        assert_eq!(allocate_root(&db, "a").await.unwrap(), 41);
    })
    .unwrap()
}

/// Let the other first caller run between reading the allocator and advancing it.
struct YieldAfterSequenceRead(RegolithStore);

impl corekv::private::Sealed for YieldAfterSequenceRead {}

#[async_trait::async_trait]
impl Store for YieldAfterSequenceRead {
    fn crdts(&self) -> &storage::Crdts {
        self.0.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        let range = self.0.allocate(key, count).await?;
        if count == 0 {
            futures_lite::future::yield_now().await;
        }
        Ok(range)
    }

    async fn new_txn(&self, readonly: bool) -> storage::Result<Box<dyn corekv::Txn>> {
        self.0.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: corekv::RetryOptions,
        attempt: corekv::RetryAttempt,
    ) -> Result<corekv::RetryAttemptValue, corekv::RetryAttemptError> {
        self.0.transact_retry(options, attempt).await
    }

    async fn close(&self) -> storage::Result<()> {
        self.0.close().await
    }
}

#[test]
fn collection_roots_seed_once_on_concurrent_first_use() {
    workers::block_on(async {
        let db = DB::new(YieldAfterSequenceRead(RegolithStore::in_memory().unwrap())).unwrap();
        write_legacy_counter(&db, &(u32::MAX - 2).to_be_bytes()).await;

        let (a, b) = futures::join!(allocate_root(&db, "a"), allocate_root(&db, "b"));
        let mut roots = [a.unwrap(), b.unwrap()];
        roots.sort_unstable();
        assert_eq!(roots, [u32::MAX - 1, u32::MAX]);
    })
    .unwrap()
}

#[test]
fn collection_roots_do_not_wrap_at_the_storage_limit() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        write_legacy_counter(&db, &(u32::MAX - 1).to_be_bytes()).await;

        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        assert_eq!(
            db.ensure_persisted_collection_short_id(&system, "a")
                .await
                .unwrap(),
            u32::MAX
        );
        let error = db
            .ensure_persisted_collection_short_id(&system, "b")
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("collection short-ID sequence exhausted"));
        assert!(system
            .get(&CollectionID::new("b").bytes())
            .await
            .unwrap()
            .is_none());
    })
    .unwrap()
}

#[test]
fn test_db_txn_multiple_writes_single_commit() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_txn(basic_txn);

        // Multiple writes in single transaction
        txn.datastore()
            .unwrap()
            .set(b"key1", b"value1")
            .await
            .unwrap();
        txn.datastore()
            .unwrap()
            .set(b"key2", b"value2")
            .await
            .unwrap();
        txn.datastore()
            .unwrap()
            .set(b"key3", b"value3")
            .await
            .unwrap();

        txn.commit().await.unwrap();

        // Verify all persisted
        let basic_txn = BasicTxn::new(&*store, 2, true).await.unwrap();
        let txn = new_txn(basic_txn);
        assert_eq!(
            txn.datastore().unwrap().get(b"key1").await.unwrap(),
            Some(Bytes::from_static(b"value1"))
        );
        assert_eq!(
            txn.datastore().unwrap().get(b"key2").await.unwrap(),
            Some(Bytes::from_static(b"value2"))
        );
        assert_eq!(
            txn.datastore().unwrap().get(b"key3").await.unwrap(),
            Some(Bytes::from_static(b"value3"))
        );
    })
    .unwrap()
}

#[test]
fn test_db_txn_overwrite_value() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());

        // Write initial value
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_txn(basic_txn);
        txn.datastore()
            .unwrap()
            .set(b"key", b"initial")
            .await
            .unwrap();
        txn.commit().await.unwrap();

        // Overwrite value
        let basic_txn = BasicTxn::new(&*store, 2, false).await.unwrap();
        let txn = new_txn(basic_txn);
        txn.datastore()
            .unwrap()
            .set(b"key", b"updated")
            .await
            .unwrap();
        txn.commit().await.unwrap();

        // Verify updated value
        let basic_txn = BasicTxn::new(&*store, 3, true).await.unwrap();
        let txn = new_txn(basic_txn);
        assert_eq!(
            txn.datastore().unwrap().get(b"key").await.unwrap(),
            Some(Bytes::from_static(b"updated"))
        );
    })
    .unwrap()
}

#[test]
fn test_db_txn_delete_value() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());

        // Write initial value
        let basic_txn = BasicTxn::new(&*store, 1, false).await.unwrap();
        let txn = new_txn(basic_txn);
        txn.datastore()
            .unwrap()
            .set(b"key", b"value")
            .await
            .unwrap();
        txn.commit().await.unwrap();

        // Delete value
        let basic_txn = BasicTxn::new(&*store, 2, false).await.unwrap();
        let txn = new_txn(basic_txn);
        txn.datastore().unwrap().delete(b"key").await.unwrap();
        txn.commit().await.unwrap();

        // Verify deleted
        let basic_txn = BasicTxn::new(&*store, 3, true).await.unwrap();
        let txn = new_txn(basic_txn);
        assert_eq!(txn.datastore().unwrap().get(b"key").await.unwrap(), None);
    })
    .unwrap()
}
