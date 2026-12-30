//! A filtered upsert must not treat a tombstone as its live update target.
use integration_test::actions::{Actions, AddCollection, AddDoc, DeleteDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn upsert(value: i64) -> Text {
    format!(r#"mutation {{ upsert_Row(filter: {{key: {{_eq: "a"}}}}, add: {{key: "a", value: {value}}}, update: {{value: 2}}) {{ _docID key value }} }}"#).into()
}

fn both(live: i64) -> Actions {
    Request {
        request: "{ Row(showDeleted: true, order: {value: ASC}) { _docID key value _deleted } }"
            .into(),
        expected_data: json!({"Row":[
            {"_docID":m::r("deleted"),"key":"a","value":1,"_deleted":true},
            {"_docID":m::r("replacement"),"key":"a","value":live,"_deleted":false}
        ]}),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.mutation.upsert.deleted")]
fn a_filtered_upsert_creates_beside_a_tombstone_then_updates_only_the_live_row() {
    let diagnostic = m::concat([
        json!("a document with the given ID has been deleted. DocID: "),
        m::r("deleted"),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Row { key: String value: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Row".into(),
                doc_map: Some(json!({ "key": "a", "value": 1 })),
                common: Common {
                    capture: captures([("deleted", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            DeleteDoc {
                collection: "Row".into(),
                doc_id: Text::reference("deleted"),
                expected_data: json!({ "deleted": true }),
                ..Default::default()
            }
            .into(),
            Request {
                request: upsert(1),
                expected_data: json!({
                    "result": { "data": null, "errors": [{ "message": diagnostic }] },
                    "error": ""
                }),
                common: Common {
                    envelope: true,
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Row { _docID key value } }".into(),
                expected_data: json!({ "Row": [] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: upsert(7),
                expected_data: json!({ "upsert_Row": [{
                    "_docID": m::all(json!([m::doc_id(), m::not(m::r("deleted"))])),
                    "key": "a", "value": 7
                }]}),
                common: Common {
                    capture: captures([("replacement", "/data/upsert_Row/0/_docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            both(7),
            Request {
                request: upsert(1),
                expected_data: json!({ "upsert_Row": [{
                    "_docID": m::r("replacement"), "key": "a", "value": 2
                }]}),
                ..Default::default()
            }
            .into(),
            both(2),
        ])
    }
    .execute();
}
