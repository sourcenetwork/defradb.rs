//! Root counts use the same relation IDs as an explicit selection.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};
use testo::action::ActionInstance;

fn add(collection: &str, doc: Value, key: &'static str) -> ActionInstance<Actions> {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        common: Common {
            capture: captures([(key, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn request(query: &str, expected_data: Value) -> ActionInstance<Actions> {
    Request {
        request: query.into(),
        expected_data,
        ..Default::default()
    }
    .into()
}

fn linked() -> Vec<ActionInstance<Actions>> {
    vec![
        AddCollection {
            sdl: "type Book { name: String author: Author }
                  type Author { name: String published: Book @primary }"
                .into(),
            ..Default::default()
        }
        .into(),
        add("Book", json!({"name": "First"}), "first"),
        add("Book", json!({"name": "Second"}), "second"),
        add(
            "Author",
            json!({"name": "Sam", "_publishedID": m::r("first")}),
            "one",
        ),
        add(
            "Author",
            json!({"name": "Sam", "_publishedID": m::r("second")}),
            "two",
        ),
    ]
}

fn unlinked() -> [ActionInstance<Actions>; 2] {
    [
        add("Book", json!({"name": "Third"}), "third"),
        add("Book", json!({"name": "Fourth"}), "fourth"),
    ]
}

#[test]
#[mantra_macros::req_test("go.query.simple.aggregate.count-group-by")]
fn reverse_relation() {
    let mut actions = linked();
    actions.push(request(
        "{ Book(order: {name: ASC}) { _authorID } }",
        json!({"Book": [{"_authorID": m::r("one")}, {"_authorID": m::r("two")}]}),
    ));
    let query = "{ COUNT(Book: {groupBy: [author]}) }";
    actions.push(request(query, json!({"COUNT": 2})));
    actions.extend(unlinked());
    actions.push(request(query, json!({"COUNT": 3})));
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.simple.aggregate.count-group-by")]
fn reverse_id() {
    let mut actions = linked();
    let query = "{ COUNT(Book: {groupBy: [_authorID]}) }";
    actions.push(request(query, json!({"COUNT": 2})));
    actions.extend(unlinked());
    actions.push(request(query, json!({"COUNT": 3})));
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.simple.aggregate.count-group-by")]
fn filtered_reverse_relation() {
    let mut actions = linked();
    actions.extend(unlinked());
    actions.push(request(
        r#"{ COUNT(Book: {filter: {name: {_neq: "Second"}}, groupBy: [author]}) }"#,
        json!({"COUNT": 2}),
    ));
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.simple.aggregate.count-group-by")]
fn stored_relation() {
    let mut actions = linked();
    actions.push(request(
        "{ COUNT(Author: {groupBy: [published]}) }",
        json!({"COUNT": 2}),
    ));
    actions.push(request(
        "{ COUNT(Author: {groupBy: [_publishedID]}) }",
        json!({"COUNT": 2}),
    ));
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}
