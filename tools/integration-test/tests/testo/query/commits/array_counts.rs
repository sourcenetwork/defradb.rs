use integration_test::actions::{Actions, AddCollection, AddDoc, Request, UpdateDoc};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};
use testo::action::ActionInstance;

fn history() -> [ActionInstance<Actions>; 3] {
    [
        AddCollection {
            sdl: "type Users { name: String age: Int }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({"name":"John", "age":21})),
            common: Common {
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({"age":22}),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
    ]
}

fn counts(tail: &str, expected: Value) -> Request {
    Request {
        request: Text::concat([
            Text::from("{ _commits(docID: \""),
            Text::reference("doc"),
            Text::from("\""),
            Text::from(tail),
            Text::from(" }"),
        ]),
        expected_data: json!({"_commits": expected}),
        common: Common {
            compare: Some(true),
            unordered_documents: vec!["/data/_commits".into()],
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("go.query.commits.links.count")]
fn counts_without_sibling_fields() {
    let [schema, create, update] = history();
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            schema,
            create,
            counts(
                ") { n: COUNT(field: links) }",
                json!([{"n":0},{"n":0},{"n":2}]),
            )
            .into(),
            update,
            counts(
                ") { n: COUNT(field: links) h: COUNT(field: heads) }",
                json!([{"n":0,"h":1}, {"n":1,"h":1}, {"n":0,"h":0}, {"n":0,"h":0}, {"n":2,"h":0}]),
            )
            .into(),
            counts(
                ", order: {height: ASC}, offset: 1, limit: 2) { h: COUNT(field: heads) }",
                json!([{"h":0}, {"h":0}]),
            )
            .into(),
            counts(", offset: 5) { n: COUNT(field: links) }", json!([])).into(),
            counts(
                ", groupBy: null) { n: COUNT(field: links) }",
                json!([{"n":0},{"n":0},{"n":0},{"n":1},{"n":2}]),
            )
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.commits.group")]
fn explicit_group_totals_include_the_update() {
    let [schema, create, update] = history();
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            schema,
            create,
            update,
            counts(
                ", groupBy: [], offset: 1) { n: COUNT(field: links) }",
                json!([]),
            )
            .into(),
            counts(
                ", groupBy: []) { n: COUNT(field: links) h: COUNT(field: heads) }",
                json!([{"n":3,"h":2}]),
            )
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
