use integration_test::actions::{AddCollection, AddDoc, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.mutation.update.required_timestamp")]
fn rejected_null_update_preserves_required_timestamp_and_prior_edit() {
    let created_at = "2024-01-01T00:00:00Z";
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Users { name: String, createdAt: DateTime! }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John", "createdAt": created_at })),
                common: Common {
                    capture: captures([("user", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("user"),
                doc_map: json!({ "name": "Jane" }),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("user"),
                doc_map: json!({ "name": "Bob", "createdAt": null }),
                expected_error: Some(
                    "null value provided for non-nillable field. Name: createdAt".into(),
                ),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { _docID createdAt name } }".into(),
                expected_data: json!({
                    "Users": [{ "_docID": m::r("user"), "createdAt": created_at, "name": "Jane" }]
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}
