//! A collection and its fields are named by GraphQL names, however the
//! definition arrives: a patch that names a field otherwise is refused whole.

use db::DB;
use defra_core::RequestContext;
use std::sync::Arc;
use storage::RegolithStore;

fn new_db() -> Arc<DB> {
    Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap())
}

const NOT_A_NAME: &str = "nick } other { _docID";

async fn with_users() -> Arc<DB> {
    let db = new_db();
    db.add_collection(
        &RequestContext::default(),
        "type Users { name: String age: Int }",
    )
    .await
    .unwrap();
    db
}

async fn field_names(db: &DB) -> Vec<String> {
    db.get_collection("Users")
        .unwrap()
        .unwrap()
        .schema()
        .fields
        .iter()
        .map(|field| field.name.clone())
        .collect()
}

#[test]
fn a_patch_adds_a_field_named_by_a_graphql_name_and_refuses_any_other() {
    workers::block_on(async {
        let db = with_users().await;
        let ctx = RequestContext::default();
        let patch = |name: &str| {
            serde_json::json!([{
                "op": "add",
                "path": "/Users/Fields/-",
                "value": {"Name": name, "Kind": "String"}
            }])
            .to_string()
        };

        for name in [NOT_A_NAME, "a b", "1st", "caf\u{e9}", "a-b", ""] {
            let before = field_names(&db).await;
            let error = db
                .patch_collection(&ctx, &patch(name), None)
                .await
                .expect_err(name);
            assert!(
                error.to_string().contains(&schema::name_refusal(name)),
                "{name:?}: {error}"
            );
            assert_eq!(field_names(&db).await, before, "{name:?} changed nothing");
        }

        db.patch_collection(&ctx, &patch("nick_2"), None)
            .await
            .unwrap();
        assert!(field_names(&db).await.contains(&"nick_2".to_string()));
    })
    .unwrap()
}

#[test]
fn a_patch_renames_a_field_to_a_graphql_name_only() {
    workers::block_on(async {
        let db = with_users().await;
        let ctx = RequestContext::default();
        let index = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .fields
            .iter()
            .position(|field| field.name == "age")
            .unwrap();
        let rename = |name: &str| {
            serde_json::json!([{
                "op": "replace",
                "path": format!("/Users/Fields/{index}/Name"),
                "value": name
            }])
            .to_string()
        };

        let error = db
            .patch_collection(&ctx, &rename(NOT_A_NAME), None)
            .await
            .expect_err("a rename to text that is not a name");
        assert!(
            error
                .to_string()
                .contains(&schema::name_refusal(NOT_A_NAME)),
            "{error}"
        );
        assert!(field_names(&db).await.contains(&"age".to_string()));
    })
    .unwrap()
}
