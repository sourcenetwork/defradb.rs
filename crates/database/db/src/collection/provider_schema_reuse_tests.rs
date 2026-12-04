//! Writable `TxnCollectionProvider` reuses the committed query schema `Arc`
//! when the persisted definition, short ID, and index statuses match, while
//! reflecting uncommitted in-transaction DDL, index-action, and migration
//! changes without returning stale cached schemas.

use std::sync::Arc;

use lens::{LensConfig, LensModule};
use query::fetcher::CollectionProvider;
use schema::{CType, CollectionVersion, FieldDescription, FieldKind};
use storage::corekv::Key;
use storage::keys::systemstore::{
    CollectionID, CollectionKey, CollectionNameKey, REINDEX_OWED_PREFIX,
};
use storage::RegolithStore;

use super::TxnCollectionProvider;
use crate::collection::Collection;
use crate::database::DB;
use crate::txn::{reclaim, LentTxn};

const SDL: &str = "type Users { name: String @index age: Int } \
                   type Books { title: String @index }";

async fn db() -> Arc<DB<RegolithStore>> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();
    db
}

fn empty_module() -> LensModule {
    LensModule::from_bytes(vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00])
}

#[test]
fn writable_provider_reuses_committed_query_schema_arc() {
    workers::block_on(async {
        let db = db().await;
        let committed = db.query_schema("Users").unwrap();
        let txn: LentTxn<RegolithStore> = Arc::new(db.new_txn(false).await.unwrap());
        let provider = TxnCollectionProvider::new(db.clone(), &txn);

        let by_name = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(Arc::ptr_eq(&by_name, &committed));

        let by_version = provider
            .get_collection_by_version_id(&committed.version_id)
            .await
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&by_version, &committed));

        drop(provider);
        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

#[test]
fn writable_provider_reflects_uncommitted_index_action_and_reindex_owed() {
    workers::block_on(async {
        let db = db().await;
        let committed_users = db.query_schema("Users").unwrap();
        let committed_books = db.query_schema("Books").unwrap();
        let txn: LentTxn<RegolithStore> = Arc::new(db.new_txn(false).await.unwrap());
        let provider = TxnCollectionProvider::new(db.clone(), &txn);

        let index_id = committed_users.indexes.first().unwrap().id.to_string();
        let system = txn.systemstore().unwrap();
        crate::database::action::stage_action_start(
            &system,
            &committed_users.collection_id,
            defra_core::Action::BACKFILL_INDEX,
            &index_id,
        )
        .await
        .unwrap();
        system
            .set(
                &[
                    REINDEX_OWED_PREFIX,
                    committed_books.collection_id.as_bytes(),
                ]
                .concat(),
                br#"{"token":17,"migration_destination":null}"#,
            )
            .await
            .unwrap();
        drop(system);

        let users = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(!Arc::ptr_eq(&users, &committed_users));
        assert!(users.indexes.is_empty());

        let users_by_version = provider
            .get_collection_by_version_id(&committed_users.version_id)
            .await
            .unwrap()
            .unwrap();
        assert!(!Arc::ptr_eq(&users_by_version, &committed_users));
        assert!(users_by_version.indexes.is_empty());

        let books = provider.get_collection("Books").await.unwrap().unwrap();
        assert!(!Arc::ptr_eq(&books, &committed_books));
        assert!(books.indexes.is_empty());

        drop(provider);
        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

#[test]
fn writable_provider_reflects_uncommitted_ddl_and_migration() {
    workers::block_on(async {
        let db = db().await;
        let committed_users = db.query_schema("Users").unwrap();
        let txn: LentTxn<RegolithStore> = Arc::new(db.new_txn(false).await.unwrap());
        let provider = TxnCollectionProvider::new(db.clone(), &txn);

        let config = LensConfig::new(&committed_users.version_id, "users-next", empty_module());
        db.set_migration_in_txn(&txn, config, None).await.unwrap();

        let migrated = provider
            .get_collection_by_version_id("users-next")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(migrated.version_id, "users-next");

        // Staging a migration owes a reindex on Users, hiding its indexes.
        let users_after_migration = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(users_after_migration.indexes.is_empty());

        // An uncommitted definition rewrite under the same version_id must not
        // reuse the stale committed schema.
        let mut modified = (*committed_users).clone();
        modified.fields.push(FieldDescription::new(
            "f_extra",
            "email",
            FieldKind::string(),
            CType::LwwRegister,
        ));
        let modified_bytes = serde_json::to_vec(&modified).unwrap();
        let system = txn.systemstore().unwrap();
        system
            .set(
                &CollectionKey::new(&committed_users.version_id).bytes(),
                &modified_bytes,
            )
            .await
            .unwrap();

        // An inline definition stored directly under the name key is decoded
        // without requiring a committed entry.
        let inline_schema = CollectionVersion::new("InlineCol", "inline-v1", "inline-c1", vec![]);
        let inline_bytes = serde_json::to_vec(&inline_schema).unwrap();
        let inline_root_id =
            crate::collection::ensure_persisted_collection_short_id(&system, "inline-c1")
                .await
                .unwrap();
        system
            .set(&CollectionNameKey::new("InlineCol").bytes(), &inline_bytes)
            .await
            .unwrap();
        drop(system);

        let users_by_name = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(!Arc::ptr_eq(&users_by_name, &committed_users));
        assert!(users_by_name
            .fields
            .iter()
            .any(|field| field.name == "email"));

        let users_by_version = provider
            .get_collection_by_version_id(&committed_users.version_id)
            .await
            .unwrap()
            .unwrap();
        assert!(!Arc::ptr_eq(&users_by_version, &committed_users));
        assert!(users_by_version
            .fields
            .iter()
            .any(|field| field.name == "email"));

        let inline = provider.get_collection("InlineCol").await.unwrap().unwrap();
        assert_eq!(inline.version_id, "inline-v1");
        assert_eq!(inline.root_id, inline_root_id);

        drop(provider);
        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

#[test]
fn writable_provider_preserves_pinned_collection_and_committed_fallback() {
    workers::block_on(async {
        let db = db().await;
        let committed_users = db.query_schema("Users").unwrap();
        let txn: LentTxn<RegolithStore> = Arc::new(db.new_txn(false).await.unwrap());
        let provider = TxnCollectionProvider::new(db.clone(), &txn);

        let mut pinned_schema = (*committed_users).clone();
        pinned_schema.version_id = "pinned-v0".into();
        let pinned = Collection::new(pinned_schema, db.crdts().clone());
        let pinned_query = pinned.schema_for_queries();
        txn.pin_collection(pinned);

        let from_pin = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(Arc::ptr_eq(&from_pin, &pinned_query));

        txn.unpin_collection();
        let system = txn.systemstore().unwrap();
        system
            .delete(&CollectionNameKey::new("Users").bytes())
            .await
            .unwrap();
        drop(system);

        let from_fallback = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(Arc::ptr_eq(&from_fallback, &committed_users));

        drop(provider);
        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

#[test]
fn readonly_version_lookup_ignores_later_committed_reindex_owed() {
    workers::block_on(async {
        let db = db().await;
        let before_users = db.query_schema("Users").unwrap();
        assert_eq!(before_users.indexes.len(), 1);

        // Open a read-only transaction before a later commit marks a reindex
        // owed and reloads the live process cache to hide Users' indexes.
        let ro_txn: LentTxn<RegolithStore> = Arc::new(db.new_txn(true).await.unwrap());
        let ro_provider = TxnCollectionProvider::new(db.clone(), &ro_txn);

        let write_txn = db.new_txn(false).await.unwrap();
        let system = write_txn.systemstore().unwrap();
        system
            .set(
                &[REINDEX_OWED_PREFIX, before_users.collection_id.as_bytes()].concat(),
                br#"{"token":17,"migration_destination":null}"#,
            )
            .await
            .unwrap();
        drop(system);
        write_txn.commit().await.unwrap();
        db.load_collections().await.unwrap();

        let after_users = db.query_schema("Users").unwrap();
        assert!(after_users.indexes.is_empty());

        // Under INV_OneSnapshot, looking up by version ID in the older read-only
        // transaction must still expose its snapshot's index, never the live
        // cache's reindex-owed projection.
        let snapshot_users = ro_provider
            .get_collection_by_version_id(&before_users.version_id)
            .await
            .unwrap()
            .unwrap();
        assert!(!Arc::ptr_eq(&snapshot_users, &after_users));
        assert_eq!(snapshot_users.indexes.len(), 1);

        drop(ro_provider);
        reclaim(ro_txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

#[test]
fn writable_provider_does_not_reuse_schema_when_persisted_root_id_differs() {
    workers::block_on(async {
        let db = db().await;
        let committed_users = db.query_schema("Users").unwrap();
        let new_root_id = committed_users.root_id + 100;
        let txn: LentTxn<RegolithStore> = Arc::new(db.new_txn(false).await.unwrap());
        let provider = TxnCollectionProvider::new(db.clone(), &txn);

        let system = txn.systemstore().unwrap();
        system
            .set(
                &CollectionID::new(&committed_users.collection_id).bytes(),
                new_root_id.to_string().as_bytes(),
            )
            .await
            .unwrap();
        drop(system);

        let by_name = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(!Arc::ptr_eq(&by_name, &committed_users));
        assert_eq!(by_name.root_id, new_root_id);

        let by_version = provider
            .get_collection_by_version_id(&committed_users.version_id)
            .await
            .unwrap()
            .unwrap();
        assert!(!Arc::ptr_eq(&by_version, &committed_users));
        assert_eq!(by_version.root_id, new_root_id);

        drop(provider);
        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

#[test]
fn writable_provider_reuses_query_schema_arc_when_query_schema_differs_from_def() {
    workers::block_on(async {
        let db = db().await;
        let users = db.query_schema("Users").unwrap();

        let write_txn = db.new_txn(false).await.unwrap();
        let system = write_txn.systemstore().unwrap();
        system
            .set(
                &[REINDEX_OWED_PREFIX, users.collection_id.as_bytes()].concat(),
                br#"{"token":17,"migration_destination":null}"#,
            )
            .await
            .unwrap();
        drop(system);
        write_txn.commit().await.unwrap();
        db.load_collections().await.unwrap();

        let committed = db.query_schema("Users").unwrap();
        let full = db.get_collection("Users").unwrap().unwrap();
        // With a reindex owed, query_schema is a distinct Arc from def; reuse
        // must still share the prebuilt query_schema Arc without cloning.
        assert!(!Arc::ptr_eq(&full.schema_arc(), &committed));
        assert!(committed.indexes.is_empty());

        let txn: LentTxn<RegolithStore> = Arc::new(db.new_txn(false).await.unwrap());
        let provider = TxnCollectionProvider::new(db.clone(), &txn);

        let by_name = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(Arc::ptr_eq(&by_name, &committed));

        let by_version = provider
            .get_collection_by_version_id(&committed.version_id)
            .await
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&by_version, &committed));

        drop(provider);
        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}
