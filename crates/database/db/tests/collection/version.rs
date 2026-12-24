use crate::{Error, DB};
use defra_core::RequestContext;
use schema::CollectionVersion;
use std::sync::Arc;
use storage::corekv::Key;
use storage::keys::{datastore::ViewCacheKey, systemstore::CollectionNameKey};
use storage::RegolithStore;

async fn mixed_versions() -> (Arc<DB>, CollectionVersion, CollectionVersion) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let context = RequestContext::ambient();
    db.add_collection(
        &context,
        "type Users { name: String } type Source { name: String }",
    )
    .await
    .unwrap();
    let original = db.require_collection("Users").unwrap().schema().clone();
    let mut view = original.clone();
    view.name = "UserView".into();
    view.is_active = false;
    let select = query::parse_query_with_limits(
        "query { Source { name } }",
        None,
        query::QueryLimits::default(),
    )
    .unwrap()
    .remove(0);
    view.query = Some(schema::QuerySource::new(query::select_to_go_json(&select)));
    let block = schema::generate_collection_block_full(
        None,
        &[],
        2,
        &[original.version_id.parse().unwrap()],
    )
    .unwrap();
    let txn = db.new_txn(false).await.unwrap();
    txn.blockstore()
        .unwrap()
        .set(&block.cid.to_bytes(), &block.bytes)
        .await
        .unwrap();
    txn.commit().await.unwrap();
    view.version_id = block.cid.to_string();
    let patch = serde_json::json!([
        {"op": "add", "path": format!("/{}", view.version_id), "value": view}
    ]);
    db.patch_collection(&context, &patch.to_string(), None)
        .await
        .unwrap();
    (db, original, view)
}

async fn assert_held(db: &DB, version: &CollectionVersion, key: &[u8]) {
    let error = db
        .delete_collection_version(&version.version_id, &[])
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::InvalidPatch(message)
        if message.contains("cannot delete a collection that has documents")),
        "{error}"
    );
    let reader = db.new_txn(true).await.unwrap();
    assert_eq!(
        reader
            .get_collection("Users")
            .await
            .unwrap()
            .unwrap()
            .version_id(),
        version.version_id
    );
    assert!(reader.datastore().unwrap().has(key).await.unwrap());
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents")]
fn a_last_query_version_keeps_document_rows_and_isolated_deletion_markers() {
    workers::block_on(async {
        let (db, original, view) = mixed_versions().await;
        let body = storage::keys::doc_key(&original.collection_id, 7);
        let marker = storage::keys::deleted_doc_key(&original.collection_id, 7);
        let txn = db.new_txn(false).await.unwrap();
        txn.datastore().unwrap().set(&body, b"{}").await.unwrap();
        txn.commit().await.unwrap();
        db.set_active_collection_version(&view.version_id)
            .await
            .unwrap();
        db.delete_collection_version(&original.version_id, &[])
            .await
            .unwrap();
        assert_held(&db, &view, &body).await;

        // A marker alone must hold the root even without the document body.
        let txn = db.new_txn(false).await.unwrap();
        txn.datastore().unwrap().delete(&body).await.unwrap();
        txn.datastore()
            .unwrap()
            .set(&marker, &[crate::collection::DELETED_MARKER])
            .await
            .unwrap();
        txn.commit().await.unwrap();
        assert_held(&db, &view, &marker).await;
        let txn = db.new_txn(false).await.unwrap();
        txn.datastore().unwrap().delete(&marker).await.unwrap();
        txn.commit().await.unwrap();
        db.delete_collection_version(&view.version_id, &[])
            .await
            .unwrap();
        assert!(!db.has_collection("Users").unwrap());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents")]
fn a_last_document_version_keeps_cached_query_rows() {
    workers::block_on(async {
        let (db, original, view) = mixed_versions().await;
        let cached = ViewCacheKey::new(view.root_id, 0, 0).bytes();
        let txn = db.new_txn(false).await.unwrap();
        txn.datastore()
            .unwrap()
            .set(&cached, br#"{"name":"Ada"}"#)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        db.delete_collection_version(&view.version_id, &[])
            .await
            .unwrap();
        assert_held(&db, &original, &cached).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn a_last_document_version_retires_the_old_refresh() {
    workers::block_on(async {
        for by_name in [false, true] {
            let (db, document, view) = mixed_versions().await;
            let lease = db
                .register_action(&view.collection_id, crate::Action::REFRESH_DATASTORE)
                .await
                .unwrap();
            db.delete_collection_version(&view.version_id, &[])
                .await
                .unwrap();
            assert_eq!(db.list_actions().await.unwrap().len(), 1);
            assert_eq!(
                db.require_collection("Users").unwrap().schema().root_id,
                view.root_id
            );

            if by_name {
                db.delete_collection("Users").await.unwrap();
            } else {
                db.delete_collection_version(&document.version_id, &[])
                    .await
                    .unwrap();
            }
            assert!(db.list_actions().await.unwrap().is_empty());
            let read = db.new_txn(true).await.unwrap();
            assert_eq!(
                crate::collection::load_persisted_collection_short_id(
                    &read.systemstore().unwrap(),
                    &view.collection_id,
                )
                .await
                .unwrap(),
                None
            );
            read.discard().unwrap();

            let fresh = db
                .add_collection(&RequestContext::ambient(), "type Users { name: String }")
                .await
                .unwrap()
                .remove(0);
            assert_eq!(fresh.collection_id, view.collection_id);
            assert_ne!(fresh.root_id, view.root_id);
            db.fail_action(lease, "late failure").await.unwrap();
            assert!(db.list_actions().await.unwrap().is_empty());
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.transaction_rename_lookup")]
fn deletion_prefers_the_active_legacy_binding_and_skips_removed_versions() {
    workers::block_on(async {
        let (db, original, view) = mixed_versions().await;
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        let active = CollectionNameKey::new("Users").bytes();
        system
            .set(&active, &serde_json::to_vec(&original).unwrap())
            .await
            .unwrap();
        system
            .set(
                &CollectionNameKey::new("Alias").bytes(),
                view.version_id.as_bytes(),
            )
            .await
            .unwrap();
        let names = super::registered_name_entries(&system).await.unwrap();
        drop(system);
        let versions = db.get_all_collection_versions_with_txn(&txn).await.unwrap();
        db.delete_selected_versions(
            &txn,
            &RequestContext::ambient(),
            vec![original.version_id],
            &versions,
            &[],
        )
        .await
        .unwrap();
        let system = txn.systemstore().unwrap();
        assert!(!system.has(&active).await.unwrap());
        assert_eq!(
            super::registered_name_from_entries(&system, &view.collection_id, &names)
                .await
                .unwrap(),
            Some("Alias")
        );
        assert!(system
            .has(&CollectionNameKey::new("Source").bytes())
            .await
            .unwrap());
    })
    .unwrap();
}
