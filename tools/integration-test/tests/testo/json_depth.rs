//! Ordinary nested JSON survives a local write, read and leaf patch.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn nested_json_round_trips_and_accepts_a_local_patch() {
    let original = json!({
        "catalog": {"items": [[{"name": "tea"}], []], "label": "pantry"},
        "draft": false,
    });
    let patched = json!({
        "catalog": {"items": [[{"name": "coffee"}]], "label": "pantry"},
        "draft": false,
    });

    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        actions: vec![
            AddCollection {
                sdl: r#"type Note { meta: JSON @crdt(type: "json") }"#.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({"meta": original})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Note { meta } }".into(),
                expected_data: json!({"Note": [{"meta": original}]}),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation {
                    update_Note(filter: {}, input: {
                        set: {meta: {catalog: {items: [[{name: "coffee"}]]}}}
                    }) { meta }
                }"#
                .into(),
                expected_data: json!({"update_Note": [{"meta": patched}]}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Note { meta } }".into(),
                expected_data: json!({"Note": [{"meta": patched}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
