use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.query.json.sub-paths")]
fn a_json_scalar_rejects_a_sub_selection() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type jsonBlob { jsonField: JSON @index }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "jsonBlob".into(),
                doc_map: Some(json!({"jsonField": {"i": {"love": "eating my family and commas"}}})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ jsonBlob { jsonField { i { love } } } }".into(),
                expected_error: Some(
                    "Field \"jsonField\" of type \"JSON\" must not have a sub selection.".into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
