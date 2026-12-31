use integration_test::actions::{AddCollection, PatchCollection, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.collection_version.define.crdt_byte")]
fn a_patch_cannot_wrap_a_crdt_code() {
    let patch = |code| {
        json!([{
            "op": "add",
            "path": "/Users/Fields/-",
            "value": {"Name": "nickname", "Kind": 2, "Typ": code},
        }])
        .to_string()
        .into()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: patch(257),
                expected_error: Some("CType must fit in one byte".into()),
                ..Default::default()
            }
            .into(),
            // A rejected patch must leave the name available for the real code 1.
            PatchCollection {
                patch: patch(1),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Users { name nickname } }".into(),
                expected_data: json!({"Users": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
