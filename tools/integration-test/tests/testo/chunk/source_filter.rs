//! Filtering a chunk collection through its generated `source` relation
//! (`defra.chunk.source_filter`).

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::support::{body, CHUNKS};

const SDL: &str = r#"type Article {
    kind: String @index
    body: String @chunk(maxChars: 64)
}"#;

#[test]
#[mantra_macros::req_test("defra.chunk.source_filter")]
fn source_doc_id_filters_use_the_source_index_and_parent_fields_join() {
    let scan = m::object(json!({"indexName": "Article__body_chunk__sourceID_ASC"}));
    // Execute explain wraps a direct FK scan in a root-only typeIndexJoin.
    let select = m::object(json!({"typeIndexJoin": {"root": {"scanNode": scan}}}));
    let operation = ["selectNode", "permissionFilterNode", "selectTopNode"]
        .into_iter()
        .fold(select, |child, key| m::object(json!({key: child})));
    let indexed = json!({"explain": m::object(json!({
        "executionSuccess": true, "operationNode": [operation],
    }))});
    TestCase::from_actions(vec![
        AddCollection {
            sdl: SDL.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({
                "kind": "public",
                "body": body(3, "rivers"),
            })),
            common: integration_test::scenario::Common {
                retry: true,
                capture: captures([("public", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({
                "kind": "secret",
                "body": body(2, "lakes"),
            })),
            common: integration_test::scenario::Common {
                retry: true,
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(format!(
                    r#"query {{ {CHUNKS}(filter: {{source: {{_docID: {{_in: [""#
                )),
                Text::reference("public"),
                Text::from(r#""]}}}) { _docID } }"#),
            ]),
            expected_data: json!({ CHUNKS: m::length(3) }),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(format!(
                    r#"query @explain(type: execute) {{ {CHUNKS}(filter: {{source: {{_docID: {{_in: [""#
                )),
                Text::reference("public"),
                Text::from(r#""]}}}) { _docID } }"#),
            ]),
            expected_data: indexed.clone(),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(format!(r#"query {{ {CHUNKS}(filter: {{source: {{_docID: {{_eq: ""#)),
                Text::reference("public"),
                Text::from(r#""}}}) { _docID } }"#),
            ]),
            expected_data: json!({ CHUNKS: m::length(3) }),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(format!(r#"query @explain(type: execute) {{ {CHUNKS}(filter: {{source: {{_docID: {{_eq: ""#)),
                Text::reference("public"),
                Text::from(r#""}}}) { _docID } }"#),
            ]),
            expected_data: indexed,
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(format!(r#"query {{ {CHUNKS}(filter: {{_and: [{{source: {{_docID: {{_eq: ""#)),
                Text::reference("public"),
                Text::from(r#""}}}, {source: {kind: {_eq: "secret"}}}]}) { _docID } }"#),
            ]),
            expected_data: json!({ CHUNKS: [] }),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(format!(r#"query {{ {CHUNKS}(filter: {{_or: [{{source: {{_docID: {{_in: [""#)),
                Text::reference("public"),
                Text::from(r#""]}}}, {source: {kind: {_eq: "secret"}}}]}) { _docID } }"#),
            ]),
            expected_data: json!({ CHUNKS: m::length(5) }),
            ..Default::default()
        }
        .into(),
        Request {
            request: format!(
                r#"query {{ {CHUNKS}(filter: {{source: {{kind: {{_eq: "public"}}}}}}) {{ _docID }} }}"#
            )
            .into(),
            expected_data: json!({ CHUNKS: m::length(3) }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
