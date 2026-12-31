//! A user hook can discard even a value visible to an existing snapshot.
//! It must not run during an open, recovery or subsequent compaction.
use regolith::{CompactionDecision, CompactionFilter};
use std::sync::Arc;
use storage::{backends::RegolithTxn, corekv::Store, RegolithStore, RegolithStoreOptions};

struct Discard;

impl CompactionFilter for Discard {
    fn name(&self) -> &'static str {
        "discard"
    }

    fn filter(&self, _level: usize, _key: &[u8], _value: &[u8]) -> CompactionDecision {
        CompactionDecision::Remove
    }

    fn filter_range_delete(&self, _level: usize, _start: &[u8], _end: &[u8]) -> CompactionDecision {
        CompactionDecision::Remove
    }
}

fn filtered(mut options: RegolithStoreOptions) -> RegolithStoreOptions {
    options.engine = options.engine.compaction_filter(Some(Arc::new(Discard)));
    options
}

fn refused<T>(result: storage::corekv::Result<T>) {
    let Err(error) = result else {
        panic!("opened with a compaction filter")
    };
    assert_eq!(
        error.to_string(),
        "backend error: RegolithStore does not support compaction filters"
    );
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction_filter")]
fn a_filter_is_refused_before_any_store_is_created() {
    for options in [
        RegolithStoreOptions::memory(),
        RegolithStoreOptions::default(),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("new");
        refused(RegolithStore::open_with_options(
            parent.join("data"),
            filtered(options),
        ));
        assert!(!parent.try_exists().unwrap());
    }
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction_filter")]
fn neither_open_mode_runs_a_filter_on_an_existing_store() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    let db = regolith::Db::open(&root, regolith::Options::default()).unwrap();
    db.put(b"draft", b"pending").unwrap();
    db.close().unwrap();
    drop(db);
    let options = filtered(RegolithStoreOptions::default());
    refused(RegolithTxn::open_read_only(&root, options.clone()));
    refused(RegolithStore::open_with_options(&root, options.clone()));
    let legacy = root.with_extension("legacy");
    std::fs::rename(&root, &legacy).unwrap();
    refused(RegolithStore::open_with_options(&root, options));
    assert!(!root.try_exists().unwrap());
    let db = regolith::Db::open_read_only(&legacy, regolith::Options::default()).unwrap();
    assert_eq!(db.get(b"draft").unwrap().as_deref(), Some(&b"pending"[..]));
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction_filter")]
fn supported_options_keep_values_visible_through_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    // Seed a real range tombstone. The storage API exposes only point deletes.
    let db = regolith::Db::open(&root, regolith::Options::default()).unwrap();
    db.put(b"draft", b"pending").unwrap();
    db.put(b"old", b"deleted").unwrap();
    db.delete_range(b"o", b"p").unwrap();
    db.close().unwrap();
    drop(db);
    workers::block_on(async {
        let mut options = RegolithStoreOptions::default();
        options.engine = options
            .engine
            .max_key_size(regolith::DEFAULT_MAX_KEY_SIZE * 2);
        let store = RegolithStore::open_with_options(&root, options).unwrap();
        let before = store.new_txn(true).await.unwrap();
        assert_eq!(
            before.get(b"draft").await.unwrap().as_deref(),
            Some(&b"pending"[..])
        );
        assert_eq!(before.get(b"old").await.unwrap(), None);
        store.compact().await.unwrap();
        for txn in [before, store.new_txn(true).await.unwrap()] {
            assert_eq!(
                txn.get(b"draft").await.unwrap().as_deref(),
                Some(&b"pending"[..])
            );
            assert_eq!(txn.get(b"old").await.unwrap(), None);
            txn.discard();
        }
        store.close().await.unwrap();
        drop(store);
        let reopened = RegolithStore::open(&root).unwrap();
        let txn = reopened.new_txn(true).await.unwrap();
        assert_eq!(
            txn.get(b"draft").await.unwrap().as_deref(),
            Some(&b"pending"[..])
        );
        assert_eq!(txn.get(b"old").await.unwrap(), None);
        txn.discard();
        reopened.close().await.unwrap();
    })
    .unwrap();
}
