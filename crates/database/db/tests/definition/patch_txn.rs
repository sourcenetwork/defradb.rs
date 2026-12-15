use defra_core::RequestContext;
use query::TransactionRegistry;
use serde_json::{json, Value};
use std::sync::Arc;
use storage::corekv::Key;
use storage::keys::systemstore::CollectionNameKey;
use storage::RegolithStore;

use crate::{txn::registry::DbTransactionRegistry, txn::DbTxn, DB};

const SDL: &str = "type Users { name: String }";

async fn patch(db: &DB<RegolithStore>, txn: &mut DbTxn<RegolithStore>, ops: Value) {
    let raw = crate::definition::patch::validate_operations(&ops.to_string()).unwrap();
    db.patch_collection_with_txn(
        txn,
        &RequestContext::ambient(),
        &raw,
        None,
        db.lens_store().clone(),
        None,
        &query::prepared::PreparedInputMemo::default(),
    )
    .await
    .unwrap();
}

async fn version_with_field(db: &DB<RegolithStore>, field: &str) -> String {
    db.get_all_collection_versions()
        .await
        .unwrap()
        .into_iter()
        .find(|version| version.fields.iter().any(|entry| entry.name == field))
        .unwrap()
        .version_id
}

#[test]
fn patch_resolves_a_legacy_full_schema_name_mapping() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, SDL).await.unwrap();
        let schema = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .clone();

        let txn = db.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        systemstore
            .set(
                &CollectionNameKey::new("Users").bytes(),
                &serde_json::to_vec(&schema).unwrap(),
            )
            .await
            .unwrap();
        drop(systemstore);
        txn.commit().await.unwrap();

        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":11}}]"#,
            None,
        )
        .await
        .unwrap();
        assert!(db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .fields
            .iter()
            .any(|field| field.name == "email"));
    })
    .unwrap();
}

#[test]
fn deleting_the_inactive_tip_refreshes_staged_and_published_schema_heads() {
    workers::block_on(async {
        let mut patched_head = None;
        for separate_commits in [false, true] {
            let context = RequestContext::ambient();
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            db.add_collection(&context, SDL).await.unwrap();
            db.patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
                None,
            )
            .await
            .unwrap();
            let base = db.get_collection("Users").unwrap().unwrap();
            let id = base.collection_id();
            let base_cid = base.version_id().parse().unwrap();
            let mut txn = db.new_txn(false).await.unwrap();
            patch(
                &db,
                &mut txn,
                json!([
                    { "op": "add", "path": "/Users/Fields/-", "value": { "Name": "email", "Kind": 11 } },
                    { "op": "replace", "path": "/Users/IsActive", "value": false },
                ]),
            )
            .await;
            let (heads, height) = txn.schema_head(id).unwrap();
            assert_eq!(height, 3);
            let branch = heads[0];
            if separate_commits {
                txn.commit().await.unwrap();
                txn = db.new_txn(false).await.unwrap();
            }

            patch(
                &db,
                &mut txn,
                json!([{ "op": "remove", "path": format!("/{branch}") }]),
            )
            .await;
            assert_eq!(txn.schema_head(id), Some((vec![base_cid], 2)));
            if separate_commits {
                assert_eq!(db.schema_heads.get(id), Some((vec![branch], 3)));
                txn.commit().await.unwrap();
                assert_eq!(db.schema_heads.get(id), Some((vec![base_cid], 2)));
                txn = db.new_txn(false).await.unwrap();
            }

            patch(
                &db,
                &mut txn,
                json!([{ "op": "add", "path": "/Users/Fields/-", "value": { "Name": "phone", "Kind": 11 } }]),
            )
            .await;
            let (heads, height) = txn.schema_head(id).unwrap();
            assert_eq!(height, 3);
            if let Some(expected) = patched_head {
                assert_eq!(heads.as_slice(), &[expected]);
            }
            patched_head = Some(heads[0]);
            let expected = (heads.clone(), height);
            txn.commit().await.unwrap();
            assert_eq!(db.schema_heads.get(id), Some(expected));
        }
    })
    .unwrap();
}

#[test]
fn statement_rollback_restores_the_staged_schema_head() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, SDL).await.unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
            None,
        )
        .await
        .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let collection_id = collection.collection_id();
        let mut txn = db.new_txn(false).await.unwrap();
        txn.make_explicit();
        patch(
            &db,
            &mut txn,
            json!([{ "op": "add", "path": "/Users/Fields/-", "value": { "Name": "email", "Kind": 11 } }]),
        )
        .await;
        let first_head = txn.schema_head(collection_id).unwrap();

        txn.set_statement_savepoint().unwrap();
        patch(
            &db,
            &mut txn,
            json!([{ "op": "add", "path": "/Users/Fields/-", "value": { "Name": "phone", "Kind": 11 } }]),
        )
        .await;
        let attempted_head = txn.schema_head(collection_id).unwrap();
        assert_ne!(attempted_head, first_head);

        txn.rollback_statement_savepoint().unwrap();
        assert_eq!(txn.schema_head(collection_id), Some(first_head.clone()));

        patch(
            &db,
            &mut txn,
            json!([{ "op": "add", "path": "/Users/Fields/-", "value": { "Name": "phone", "Kind": 11 } }]),
        )
        .await;
        assert_eq!(txn.schema_head(collection_id), Some(attempted_head));
    })
    .unwrap();
}

#[test]
fn deleting_an_older_branch_keeps_the_latest_surviving_head() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, SDL).await.unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
            None,
        )
        .await
        .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let collection_id = collection.collection_id();
        let parent = collection.version_id().to_owned();

        db.patch_collection(
            &context,
            &json!([
                { "op": "add", "path": format!("/{parent}/Fields/-"), "value": { "Name": "email", "Kind": 11 } },
                { "op": "replace", "path": format!("/{parent}/IsActive"), "value": false },
            ])
            .to_string(),
            None,
        )
        .await
        .unwrap();
        let versions = db.get_all_collection_versions().await.unwrap();
        let older_branch = versions
            .iter()
            .find(|version| version.fields.iter().any(|field| field.name == "email"))
            .unwrap()
            .version_id
            .clone();

        db.patch_collection(
            &context,
            &json!([
                { "op": "add", "path": format!("/{parent}/Fields/-"), "value": { "Name": "phone", "Kind": 11 } },
                { "op": "replace", "path": format!("/{parent}/IsActive"), "value": false },
            ])
            .to_string(),
            None,
        )
        .await
        .unwrap();
        let latest = db.schema_heads.get(collection_id).unwrap().0[0];

        db.delete_collection_version(&older_branch, &[])
            .await
            .unwrap();
        assert_eq!(db.schema_heads.get(collection_id), Some((vec![latest], 3)));
    })
    .unwrap();
}

#[test]
fn deleting_the_active_head_removes_its_name_when_an_inactive_version_survives() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, SDL).await.unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
            None,
        )
        .await
        .unwrap();
        let predecessor = db.get_collection("Users").unwrap().unwrap();
        let collection_id = predecessor.collection_id().to_string();
        let parent = predecessor.version_id().to_owned();

        db.patch_collection(
            &context,
            &json!([{
                "op": "add",
                "path": format!("/{parent}/Fields/-"),
                "value": { "Name": "email", "Kind": 11 },
            }])
            .to_string(),
            None,
        )
        .await
        .unwrap();
        let active = db.get_collection("Users").unwrap().unwrap();
        let active_id = active.version_id().to_owned();
        db.delete_collection_version(&active_id, &[]).await.unwrap();

        assert!(db.get_collection("Users").unwrap().is_none());
        let versions = db.get_all_collection_versions().await.unwrap();
        assert!(versions
            .iter()
            .any(|version| version.collection_id == collection_id && !version.is_active));
        assert!(!db.is_collection_forbidden(&collection_id).unwrap());
    })
    .unwrap();
}

#[test]
fn rename_patch_stages_and_loads_only_the_registered_name() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let mut txn = db.new_txn(false).await.unwrap();
        patch(
            &db,
            &mut txn,
            json!([{ "op": "replace", "path": "/Users/IsPlaceholder", "value": true }]),
        )
        .await;
        patch(
            &db,
            &mut txn,
            json!([
                { "op": "replace", "path": "/Users/Name", "value": "Actors" },
                { "op": "replace", "path": "/Users/IsPlaceholder", "value": false },
            ]),
        )
        .await;
        assert_eq!(txn.cached_collection("Users").unwrap().name(), "Actors");
        assert!(txn.cached_collection("Actors").is_none());

        txn.commit().await.unwrap();
        assert_eq!(
            db.get_collection("Users").unwrap().unwrap().name(),
            "Actors"
        );
        assert!(db.get_collection("Actors").unwrap().is_none());

        let fresh = db.new_txn(true).await.unwrap();
        assert_eq!(
            fresh.get_collection("Users").await.unwrap().unwrap().name(),
            "Actors"
        );
        assert!(fresh.get_collection("Actors").await.unwrap().is_none());
        fresh.load_all_collections().await.unwrap();
        assert_eq!(fresh.cached_collection_names(), ["Users"]);
        assert_eq!(fresh.cached_collection("Users").unwrap().name(), "Actors");

        let version_id = fresh
            .cached_collection("Users")
            .unwrap()
            .version_id()
            .to_owned();
        fresh.discard().unwrap();
        db.delete_collection_version(&version_id, &[])
            .await
            .unwrap();
        assert!(db.get_collection("Users").unwrap().is_none());
        assert!(db.get_collection("Actors").unwrap().is_none());
        let fresh = db.new_txn(true).await.unwrap();
        fresh.load_all_collections().await.unwrap();
        assert!(fresh.cached_collection_names().is_empty());
    })
    .unwrap();
}

#[test]
fn branching_from_an_inactive_renamed_version_keeps_the_registered_name() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, SDL).await.unwrap();
        let base_id = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();

        let mut txn = db.new_txn(false).await.unwrap();
        patch(
            &db,
            &mut txn,
            json!([{ "op": "replace", "path": "/Users/IsPlaceholder", "value": true }]),
        )
        .await;
        patch(
            &db,
            &mut txn,
            json!([
                { "op": "replace", "path": "/Users/Name", "value": "Actors" },
                { "op": "replace", "path": "/Users/IsPlaceholder", "value": false },
            ]),
        )
        .await;
        txn.commit().await.unwrap();
        let renamed_id = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();

        db.set_active_collection_version(&base_id).await.unwrap();
        db.patch_collection(
            &context,
            &json!([{
                "op": "add",
                "path": format!("/{renamed_id}/Fields/-"),
                "value": { "Name": "age", "Kind": 11 },
            }])
            .to_string(),
            None,
        )
        .await
        .unwrap();

        let collection = db.get_collection("Users").unwrap().unwrap();
        assert_eq!(collection.name(), "Actors");
        assert_ne!(collection.version_id(), renamed_id);
        assert!(db.get_collection("Actors").unwrap().is_none());
    })
    .unwrap();
}

#[test]
fn transactional_collection_delete_refreshes_the_selected_schema_head() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let sdl = "type Users { name: String }";

        let separate = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        separate.add_collection(&context, sdl).await.unwrap();
        let base_id = separate
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();
        separate
            .patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
                None,
            )
            .await
            .unwrap();
        separate
            .patch_collection(
                &context,
                &json!([
                    { "op": "add", "path": format!("/{base_id}/Fields/-"), "value": { "Name": "email", "Kind": 11 } },
                    { "op": "replace", "path": format!("/{base_id}/IsActive"), "value": false },
                ])
                .to_string(),
                None,
            )
            .await
            .unwrap();
        let email_id = version_with_field(&separate, "email").await;
        separate
            .delete_collection_version(&email_id, &[])
            .await
            .unwrap();
        separate
            .patch_collection(
                &context,
                &json!([{ "op": "add", "path": format!("/{base_id}/Fields/-"), "value": { "Name": "phone", "Kind": 11 } }])
                    .to_string(),
                None,
            )
            .await
            .unwrap();
        let separate_phone = version_with_field(&separate, "phone").await;

        let grouped = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        grouped.add_collection(&context, sdl).await.unwrap();
        assert_eq!(
            grouped
                .get_collection("Users")
                .unwrap()
                .unwrap()
                .version_id(),
            base_id
        );
        grouped
            .patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
                None,
            )
            .await
            .unwrap();
        let registry = DbTransactionRegistry::new(Arc::clone(&grouped));
        let txn_id = registry.begin(false).await.unwrap();
        registry
            .patch_collection_in_txn_as(
                &context,
                txn_id.as_str(),
                &json!([
                    { "op": "add", "path": format!("/{base_id}/Fields/-"), "value": { "Name": "email", "Kind": 11 } },
                    { "op": "replace", "path": format!("/{base_id}/IsActive"), "value": false },
                ])
                .to_string(),
                None,
            )
            .await
            .unwrap();
        registry
            .delete_collections_in_txn_as(&context, txn_id.as_str(), vec![email_id], false)
            .await
            .unwrap();
        registry
            .patch_collection_in_txn_as(
                &context,
                txn_id.as_str(),
                &json!([{ "op": "add", "path": format!("/{base_id}/Fields/-"), "value": { "Name": "phone", "Kind": 11 } }])
                    .to_string(),
                None,
            )
            .await
            .unwrap();
        registry.commit(&txn_id).await.unwrap();

        assert_eq!(version_with_field(&grouped, "phone").await, separate_phone);
    })
    .unwrap();
}
