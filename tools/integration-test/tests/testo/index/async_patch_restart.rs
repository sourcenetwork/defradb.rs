//! A restart while an async collection patch is unawaited reopens the store: the
//! patch's thread must not keep the node, and with it the directory lock, alive.

use integration_test::actions::{
    AddCollection, AddDoc, Await, NewNode, PatchCollection, Request, Restart,
};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.index.backfill.migration")]
fn restart_after_an_unawaited_async_patch_reopens_the_store() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                database_dir: Some("".into()),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type User { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "Fred" })),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch:
                    r#"[{"op":"add","path":"/User/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#
                        .into(),
                r#async: true,
                ..Default::default()
            }
            .into(),
            Restart {
                ..Default::default()
            }
            .into(),
            Await {
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User { name } }".into(),
                expected_data: json!({ "User": [{ "name": "Fred" }] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
