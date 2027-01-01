//! A query that names its documents reads those alone.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

/// `query` with `$ids` replaced by a list of the captured document IDs.
fn naming(query: &str, captured: &[&str]) -> Text {
    let (before, after) = query.split_once("$ids").unwrap();
    let mut parts = vec![Text::from(format!("{before}["))];
    for name in captured {
        parts.push(Text::from("\""));
        parts.push(Text::reference(*name));
        parts.push(Text::from("\", "));
    }
    parts.push(Text::from(format!(
        "\"bae-00000000-0000-5000-8000-000000000000\", \"not an id\"]{after}"
    )));
    Text::concat(parts)
}

fn scan_reads(documents: u64, results: u64) -> Value {
    json!(m::explain_target(
        "scanNode",
        false,
        0,
        json!({
            "docFetches": documents,
            "fieldFetches": documents * 2,
            "indexFetches": 0,
            "iterations": results + 1,
        })
    ))
}

#[test]
#[mantra_macros::req_test("defra.query.named_documents")]
fn a_filter_on_a_list_of_ids_reads_only_those_documents() {
    let user = |name: &str, age: u64| {
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": name, "age": age })),
            common: Common {
                capture: captures([(name, "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    let request = |request: Text, expected_data: Value| {
        Request {
            request,
            expected_data,
            ..Default::default()
        }
        .into()
    };
    // Out of order, twice, deleted, and from another collection.
    let named = ["Bob", "John", "Bob", "Dave", "Rex"];
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp]),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type User {
                        name: String
                        age: Int @index
                    }
                    type Pet {
                        name: String
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            user("John", 30),
            user("Alice", 25),
            user("Bob", 30),
            user("Carol", 30),
            user("Dave", 30),
            AddDoc {
                collection: "Pet".into(),
                doc_map: Some(json!({ "name": "Rex" })),
                common: Common {
                    capture: captures([("Rex", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            request(
                Text::concat([
                    Text::from("mutation { delete_User(docID: [\""),
                    Text::reference("Dave"),
                    Text::from("\"]) { name } }"),
                ]),
                json!({ "delete_User": [{ "name": "Dave" }] }),
            ),
            request(
                naming("query { User(filter: {_docID: {_in: $ids}}) { name } }", &named),
                json!({ "User": [{ "name": "John" }, { "name": "Bob" }] }),
            ),
            request(
                naming(
                    "query @explain(type: execute) { User(filter: {_docID: {_in: $ids}}) { name } }",
                    &named,
                ),
                scan_reads(2, 2),
            ),
            request(
                naming(
                    "query { User(filter: {_docID: {_in: $ids}, age: {_eq: 30}}, limit: 1, offset: 1) { name } }",
                    &named,
                ),
                json!({ "User": [{ "name": "Bob" }] }),
            ),
            request(
                naming(
                    "query @explain(type: execute) { User(filter: {_and: [{_docID: {_in: $ids}}, {age: {_eq: 30}}]}) { name } }",
                    &["Alice", "Bob"],
                ),
                scan_reads(2, 1),
            ),
            request(
                naming(
                    "query { User(filter: {_docID: {_in: $ids}}, showDeleted: true) { name } }",
                    &named,
                ),
                json!({ "User": [{ "name": "John" }, { "name": "Bob" }, { "name": "Dave" }] }),
            ),
            request(
                Text::from("query { User(filter: {_docID: {_in: []}}) { name } }"),
                json!({ "User": [] }),
            ),
        ],
        ..Default::default()
    }
    .execute();
}
