use super::bitmap::{bitmap_keys, count, create_user, BITMAP_SDL};
use db::{AutoCommitFetcher, DB};
use defra_core::RequestContext;
use query::DocFetcher;
use serde_json::{json, Value};
use std::sync::Arc;
use storage::RegolithStore;

async fn database() -> Arc<DB> {
    let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
    db.add_collection(&RequestContext::ambient(), BITMAP_SDL)
        .await
        .unwrap();
    create_user(&db, "alice").await;
    db
}

async fn patch(db: &Arc<DB>, value: Value) {
    db.patch_collection(&RequestContext::ambient(), &value.to_string(), None)
        .await
        .unwrap();
}

async fn flags(db: &Arc<DB>, expected: bool) {
    for version in db.get_all_collection_versions().await.unwrap() {
        assert_eq!(version.docid_bitmap, expected);
    }
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.patch")]
fn moving_the_flag_elsewhere_invalidates_its_source_bitmap() {
    workers::block_on(async {
        let db = database().await;
        let root = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .resolved_root_id();
        patch(
            &db,
            json!([{"op":"move","from":"/Users/DocIDBitmap","path":"/Users/IsActive"}]),
        )
        .await;
        flags(&db, false).await;
        assert_eq!(bitmap_keys(&db, root).await, (false, false));
        create_user(&db, "bob").await;
        patch(
            &db,
            json!([{"op":"add","path":"/Users/DocIDBitmap","value":true}]),
        )
        .await;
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
#[mantra_macros::req_test("defra.docid_bitmap.patch")]
fn ordered_writes_to_one_version_use_the_last_value() {
    workers::block_on(async {
        let db = database().await;
        patch(
            &db,
            json!([
                {"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}
            ]),
        )
        .await;
        patch(
            &db,
            json!([
                {"op":"add","path":"/Users/DocIDBitmap","value":false},
                {"op":"add","path":"/Users/DocIDBitmap","value":true}
            ]),
        )
        .await;
        flags(&db, true).await;
        assert_eq!(count(&db).await, Some(1));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.patch")]
fn a_whole_version_restoration_wins_over_an_earlier_leaf_write() {
    workers::block_on(async {
        let db = database().await;
        let original =
            serde_json::to_value(db.get_collection("Users").unwrap().unwrap().schema()).unwrap();
        patch(
            &db,
            json!([
                {"op":"add","path":"/Users/DocIDBitmap","value":false},
                {"op":"replace","path":"/Users","value":original}
            ]),
        )
        .await;
        flags(&db, true).await;
        assert_eq!(count(&db).await, Some(1));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.patch")]
fn copy_uses_the_engine_value_not_an_unused_member() {
    workers::block_on(async {
        let db = database().await;
        for unused in [json!(false), json!("ignored")] {
            patch(&db, json!([{"op":"add","path":"/Users/DocIDBitmap","value":false}])).await;
            patch(&db, json!([{"op":"copy","from":"/Users/IsActive","path":"/Users/DocIDBitmap","value":unused}])).await;
            flags(&db, true).await;
            assert_eq!(count(&db).await, None);
        }
    }).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.patch")]
fn move_uses_the_engine_value_not_an_unused_member() {
    workers::block_on(async {
        let db = database().await;
        for unused in [json!(false), json!("ignored")] {
            patch(&db, json!([{"op":"add","path":"/Users/DocIDBitmap","value":false}])).await;
            patch(&db, json!([{"op":"move","from":"/Users/IsActive","path":"/Users/DocIDBitmap","value":unused}])).await;
            flags(&db, true).await;
            assert!(db.get_collection("Users").unwrap().unwrap().schema().is_active);
        }
    }).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.patch")]
fn only_different_final_values_on_distinct_versions_conflict() {
    workers::block_on(async {
        let db = database().await;
        let first = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();
        patch(
            &db,
            json!([{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]),
        )
        .await;
        let second = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();
        let error = db
            .patch_collection(
                &RequestContext::ambient(),
                &json!([
                    {"op":"add","path":format!("/{first}/DocIDBitmap"),"value":false},
                    {"op":"add","path":format!("/{first}/DocIDBitmap"),"value":true},
                    {"op":"add","path":format!("/{second}/DocIDBitmap"),"value":false}
                ])
                .to_string(),
                None,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains(
            "a patch cannot give one collection's versions different @docIDBitmap values"
        ));
        flags(&db, true).await;
        assert_eq!(count(&db).await, Some(1));
        patch(
            &db,
            json!([
                {"op":"add","path":format!("/{first}/DocIDBitmap"),"value":false},
                {"op":"add","path":format!("/{first}/DocIDBitmap"),"value":true},
                {"op":"add","path":format!("/{second}/DocIDBitmap"),"value":true}
            ]),
        )
        .await;
        flags(&db, true).await;
    })
    .unwrap();
}
