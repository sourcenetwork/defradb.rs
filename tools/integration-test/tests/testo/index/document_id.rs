use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{AddCollection, AddDoc, NewIndex, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.index.document_id")]
fn document_id_pages_and_lookup_match_the_scan() {
    let lookup = || Request {
        request: Text::concat([
            Text::from(r#"query { Item(filter: {_docID: {_eq: ""#),
            Text::reference("high"),
            Text::from(r#""}}) { _docID } }"#),
        ]),
        expected_data: json!({"Item": [{"_docID": m::r("high")}]}),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Item { label: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Item".into(),
                doc_map: Some(json!({"label": "a"})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Item".into(),
                doc_map: Some(json!({"label": "b"})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Item(order: {_docID: ASC}) { _docID } }".into(),
                expected_data: json!({"Item": m::sorted_strings("_docID")}),
                common: Common {
                    capture: captures([
                        ("low", "/data/Item/0/_docID"),
                        ("high", "/data/Item/1/_docID"),
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            lookup().into(),
            NewIndex {
                collection: "Item".into(),
                index: IndexSpec {
                    name: "by_id".into(),
                    fields: vec![IndexField {
                        name: "_docID".into(),
                        descending: false,
                    }],
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            lookup().into(),
            Request {
                request: "query { Item(order: {_docID: ASC}, limit: 1) { _docID } }".into(),
                expected_data: json!({"Item": [{"_docID": m::r("low")}]}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Item(order: {_docID: DESC}, limit: 1) { _docID } }".into(),
                expected_data: json!({"Item": [{"_docID": m::r("high")}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
