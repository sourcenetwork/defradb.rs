use std::sync::Arc;

use db::definition::migration::format::{CURRENT_INDEX_FORMAT, INDEX_FORMAT_KEY};
use db::DB;
use defra_core::RequestContext;
use lens::{LensConfig, LensModule};
use schema::ORPHAN_COLLECTION_ID;
use storage::corekv::Key;
use storage::keys::systemstore::{CollectionKey, CollectionVersionKey};
use storage::RegolithStore;

#[test]
fn newer_format_is_refused_without_repairing_version_indexes() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::open(store.clone()).await.unwrap();
        let orphan = CollectionVersionKey::new("unknown", "missing").bytes();
        let future = (CURRENT_INDEX_FORMAT + 1).to_be_bytes();
        let txn = db.new_txn(false).await.unwrap();
        txn.systemstore().unwrap().set(&orphan, b"1").await.unwrap();
        txn.systemstore()
            .unwrap()
            .set(INDEX_FORMAT_KEY, &future)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        drop(db);

        assert!(matches!(DB::open(store.clone()).await,
            Err(db::Error::UnsupportedIndexFormat { stored: Some(format), .. })
                if format == CURRENT_INDEX_FORMAT + 1));
        let inspect = DB::new(store).unwrap();
        let txn = inspect.new_txn(true).await.unwrap();
        assert_eq!(
            txn.systemstore()
                .unwrap()
                .get(&orphan)
                .await
                .unwrap()
                .as_deref(),
            Some(&b"1"[..])
        );
        assert_eq!(
            txn.systemstore()
                .unwrap()
                .get(INDEX_FORMAT_KEY)
                .await
                .unwrap()
                .as_deref(),
            Some(future.as_slice())
        );
        txn.discard().unwrap();
    })
    .unwrap();
}

#[test]
fn startup_repair_keeps_live_and_unreadable_entries_and_reload_is_read_only() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = Arc::new(DB::open(store.clone()).await.unwrap());
        let collection = db
            .add_collection(&RequestContext::ambient(), "type Users { name: String }")
            .await
            .unwrap()
            .remove(0);
        db.set_migration(
            LensConfig::new(
                "missing-source",
                "missing-target",
                LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
            ),
            None,
        )
        .await
        .unwrap();
        let real =
            CollectionVersionKey::new(&collection.collection_id, &collection.version_id).bytes();
        let placeholder = CollectionVersionKey::new(ORPHAN_COLLECTION_ID, "missing-target").bytes();
        let mismatch =
            CollectionVersionKey::new("wrong-collection", &collection.version_id).bytes();
        let unreadable =
            CollectionVersionKey::new(&collection.collection_id, "unreadable-history").bytes();
        let undecodable_key = b"/collection/version/unknown/\xff";
        let txn = db.new_txn(false).await.unwrap();
        txn.systemstore()
            .unwrap()
            .set(&mismatch, b"1")
            .await
            .unwrap();
        txn.systemstore()
            .unwrap()
            .set(&unreadable, b"1")
            .await
            .unwrap();
        txn.systemstore()
            .unwrap()
            .set(undecodable_key, b"1")
            .await
            .unwrap();
        txn.systemstore()
            .unwrap()
            .set(
                &CollectionKey::new("unreadable-history").bytes(),
                b"not json",
            )
            .await
            .unwrap();
        txn.commit().await.unwrap();

        db.reload_cache().await.unwrap();
        let txn = db.new_txn(true).await.unwrap();
        assert!(txn.systemstore().unwrap().has(&mismatch).await.unwrap());
        txn.discard().unwrap();
        drop(db);

        let reopened = DB::open(store).await.unwrap();
        assert!(reopened.get_collection("Users").unwrap().is_some());
        let txn = reopened.new_txn(true).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        assert!(!systemstore.has(&mismatch).await.unwrap());
        for preserved in [
            real.as_slice(),
            placeholder.as_slice(),
            unreadable.as_slice(),
            undecodable_key,
        ] {
            assert!(
                systemstore.has(preserved).await.unwrap(),
                "entry lost: {preserved:?}"
            );
        }
        drop(systemstore);
        txn.discard().unwrap();
    })
    .unwrap();
}

#[test]
fn local_create_removes_the_replaced_placeholder_index() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let sdl = "type Users { name: String }";
        let author = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let definition = author
            .add_collection(&context, sdl)
            .await
            .unwrap()
            .remove(0);
        let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        db.set_migration(
            LensConfig::new(
                "missing-source",
                &definition.version_id,
                LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
            ),
            None,
        )
        .await
        .unwrap();
        db.add_collection(&context, sdl).await.unwrap();
        let txn = db.new_txn(true).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        assert!(!systemstore
            .has(&CollectionVersionKey::new(ORPHAN_COLLECTION_ID, &definition.version_id).bytes())
            .await
            .unwrap());
        assert!(systemstore
            .has(
                &CollectionVersionKey::new(&definition.collection_id, &definition.version_id)
                    .bytes()
            )
            .await
            .unwrap());
        drop(systemstore);
        txn.discard().unwrap();
    })
    .unwrap();
}
