use std::sync::Arc;

use db::merge::head_provider::DbHeadProvider;
use defra_core::RequestContext;
use p2p::sync::DocumentHeadProvider;
use schema::CollectionVersion;
use storage::corekv::Key;
use storage::keys::CollectionKey;
use storage::RegolithStore;

#[test]
fn version_identity_empty_and_cache_hit_do_not_read_stored_definition() {
    workers::block_on(async {
        let db = Arc::new(db::DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&RequestContext::ambient(), "type Users { name: String }")
            .await
            .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let provider = DbHeadProvider::new(db.clone());
        let store_version = async |version: &str, data: &[u8]| {
            let txn = db.new_txn(false).await.unwrap();
            txn.systemstore()
                .unwrap()
                .set(&CollectionKey::new(version).bytes(), data)
                .await
                .unwrap();
            txn.commit().await.unwrap();
        };
        // Invalid durable records make any accidental storage fallback fail.
        store_version("", b"not-json").await;
        store_version(collection.version_id(), b"not-json").await;
        assert_eq!(provider.collection_id_for_version("").await.unwrap(), None);
        assert_eq!(
            provider
                .collection_id_for_version(collection.version_id())
                .await
                .unwrap(),
            Some(collection.collection_id().into())
        );
        assert!(provider
            .collection_id_for_version("missing")
            .await
            .unwrap()
            .is_none());
    })
    .unwrap();
}

#[test]
fn version_identity_filters_placeholder_and_empty_identity_but_resolves_old_versions() {
    workers::block_on(async {
        let db = Arc::new(db::DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::ambient();
        db.add_collection(&context, "type Users { name: String }")
            .await
            .unwrap();
        let before = db.get_collection("Users").unwrap().unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();
        let after = db.get_collection("Users").unwrap().unwrap();
        assert_ne!(before.version_id(), after.version_id());
        assert_eq!(before.collection_id(), after.collection_id());
        let provider = DbHeadProvider::new(db.clone());
        let store_version = async |version: &str, data: &[u8]| {
            let txn = db.new_txn(false).await.unwrap();
            txn.systemstore()
                .unwrap()
                .set(&CollectionKey::new(version).bytes(), data)
                .await
                .unwrap();
            txn.commit().await.unwrap();
        };
        for version in [before.version_id(), after.version_id()] {
            assert_eq!(
                provider.collection_id_for_version(version).await.unwrap(),
                Some(before.collection_id().into())
            );
        }
        for (id, placeholder, identity) in [
            ("placeholder", true, "OrphanCollectionID"),
            ("empty-id", false, ""),
        ] {
            let mut definition: CollectionVersion = before.schema().clone();
            definition.version_id = id.into();
            definition.collection_id = identity.into();
            definition.is_placeholder = placeholder;
            definition.root_id = 0;
            store_version(id, &serde_json::to_vec(&definition).unwrap()).await;
            assert_eq!(provider.collection_id_for_version(id).await.unwrap(), None);
        }
        store_version("broken", b"not-json").await;
        let error = provider
            .collection_id_for_version("broken")
            .await
            .unwrap_err();
        assert!(matches!(error, p2p::Error::HeadProvider(_)));
        let mut placeholder = after.schema().clone();
        placeholder.version_id = "cached-placeholder".into();
        placeholder.is_placeholder = true;
        assert_eq!(
            db.add_collection_to_cache(placeholder).await.unwrap(),
            db::collection::Cached::Taken
        );
        store_version("cached-placeholder", b"not-json").await;
        assert_eq!(
            provider
                .collection_id_for_version("cached-placeholder")
                .await
                .unwrap(),
            None
        );
    })
    .unwrap();
}
