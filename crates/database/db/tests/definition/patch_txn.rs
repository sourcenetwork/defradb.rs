use defra_core::RequestContext;
use serde_json::{json, Value};
use storage::RegolithStore;

use crate::{txn::DbTxn, DB};

const SDL: &str = "type Users { name: String }";

async fn patch(db: &DB<RegolithStore>, txn: &mut DbTxn<RegolithStore>, ops: Value) {
    let raw = crate::definition::patch::validate_operations(&ops.to_string()).unwrap();
    db.patch_collection_with_txn(
        txn,
        &RequestContext::ambient(),
        &raw,
        None,
        db.lens_store().clone(),
    )
    .await
    .unwrap();
}

#[test]
fn deleting_the_inactive_tip_refreshes_staged_and_published_schema_heads() {
    workers::block_on(async {
        let mut patched_head = None;
        for separate_commits in [false, true] {
            let context = RequestContext::ambient();
            let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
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
fn rename_patch_stages_and_loads_only_the_registered_name() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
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
