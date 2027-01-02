//! A refused composite update names the writer and preserves both index entries.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn add(age: i64, label: &str) -> Actions {
    // A different label gives the document reusing a freed tuple a new DocID.
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": "alice", "age": age, "label": label })),
        common: Common {
            capture: captures([(label, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn lookup(age: i64, label: Option<&str>) -> Actions {
    let users = match label {
        Some(label) => {
            json!([{ "_docID": m::r(label), "name": "alice", "age": age, "label": label }])
        }
        None => json!([]),
    };
    Request {
        request: format!(
            r#"query {{ User(filter: {{name: {{_eq: "alice"}}, age: {{_eq: {age}}}}}) {{ _docID name age label }} }}"#
        )
        .into(),
        expected_data: json!({ "User": users }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.index.unique_writer")]
fn a_refused_composite_update_names_the_writer_and_preserves_both_tuples() {
    let diagnostic = m::concat([
        "failed to update index: can not index a doc's field(s) that violates unique index. DocID: ".into(),
        m::r("writer"),
        ", name: alice, age: 10. IndexName: by_name_age".into(),
    ]);
    TestCase::from_actions(vec![
        AddCollection {
            sdl: r#"
                type User @index(name: "by_name_age", unique: true, includes: [{field: "name"}, {field: "age"}]) {
                    name: String
                    age: Int
                    label: String
                }
            "#
            .into(),
            ..Default::default()
        }
        .into(),
        add(10, "holder"),
        add(20, "writer"),
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference("writer"),
            doc_map: json!({ "age": 10 }),
            common: Common {
                envelope: true,
                ..Default::default()
            },
            expected_data: json!({
                "result": null,
                "error": m::all(json!([
                    { "$match": "substring", "value": diagnostic },
                    m::not(json!({ "$match": "substring", "value": m::r("holder") })),
                ])),
            }),
            ..Default::default()
        }
        .into(),
        lookup(10, Some("holder")),
        lookup(20, Some("writer")),
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference("writer"),
            doc_map: json!({ "age": 30 }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
        lookup(20, None),
        add(20, "replacement"),
        lookup(20, Some("replacement")),
        lookup(30, Some("writer")),
        lookup(10, Some("holder")),
    ])
    .execute();
}
