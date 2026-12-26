use super::bitmap::{bitmap_keys, count, create_user, BITMAP_SDL, PLAIN_SDL};
use db::{AutoCommitFetcher, DB};
use defra_core::RequestContext;
use query::DocFetcher;
use std::sync::Arc;
use storage::RegolithStore;

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn replacing_a_version_disables_the_roots_bitmap() {
    workers::block_on(async {
        let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        let context = RequestContext::ambient();
        db.add_collection(&context, BITMAP_SDL).await.unwrap();
        create_user(&db, "alice").await;
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let short_id = collection.schema().resolved_root_id();
        let mut copy = serde_json::to_value(collection.schema()).unwrap();
        copy["DocIDBitmap"] = serde_json::json!(false);
        let patch = serde_json::json!([{"op":"replace","path":"/Users","value":copy}]);
        db.patch_collection(&context, &patch.to_string(), None)
            .await
            .unwrap();
        assert_eq!(bitmap_keys(&db, short_id).await, (false, false));
        for version in db.get_all_collection_versions().await.unwrap() {
            assert!(!version.docid_bitmap);
        }
        create_user(&db, "bob").await;
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/DocIDBitmap","value":true}]"#,
            None,
        )
        .await
        .unwrap();
        assert_eq!(count(&db).await, None);
        assert_eq!(
            AutoCommitFetcher::new(db)
                .get_all("Users")
                .await
                .unwrap()
                .len(),
            2
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn re_adding_a_collection_restarts_its_root() {
    workers::block_on(async {
        for (first, again) in [(BITMAP_SDL, PLAIN_SDL), (PLAIN_SDL, BITMAP_SDL)] {
            let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
            let context = RequestContext::ambient();
            db.add_collection(&context, "type Other { name: String }")
                .await
                .unwrap();
            db.add_collection(&context, first).await.unwrap();
            for field in ["age", "size"] {
                let patch = format!(
                    r#"[{{"op":"add","path":"/Users/Fields/-","value":{{"Name":"{field}","Kind":"Int"}}}}]"#
                );
                db.patch_collection(&context, &patch, None).await.unwrap();
            }
            db.delete_collection("Users").await.unwrap();
            db.add_collection(&context, again).await.unwrap();

            let flags: Vec<bool> = db
                .get_all_collection_versions()
                .await
                .unwrap()
                .iter()
                .filter(|version| version.name == "Users")
                .map(|version| version.docid_bitmap)
                .collect();
            assert_eq!(flags, [again == BITMAP_SDL; 2]);
            let short_id = db
                .get_collection("Users")
                .unwrap()
                .unwrap()
                .resolved_root_id();
            assert_eq!(bitmap_keys(&db, short_id).await, (false, false));
            db.patch_collection(
                &context,
                r#"[{"op":"add","path":"/Other/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
                None,
            )
            .await
            .unwrap();

            create_user(&db, "alice").await;
            db.patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/DocIDBitmap","value":true}]"#,
                None,
            )
            .await
            .unwrap();
            assert_eq!(count(&db).await, None);
        }
    })
    .unwrap();
}
