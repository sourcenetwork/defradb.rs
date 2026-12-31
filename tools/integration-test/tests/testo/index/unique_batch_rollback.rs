//! A refused second document leaves neither the first document nor its unique key.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

// The writer is Alice at age 2, not the stored Alice or the first row of the batch.
const VIOLATION: &str = "can not index a doc's field(s) that violates unique index. \
    DocID: bae-5730007b-d916-54d0-bdf0-fd6a9052522c, name: Alice";

fn check_users(after_retry: bool) -> Actions {
    let alice = json!({ "_docID": m::r("alice"), "name": "Alice", "age": 1 });
    let expected_data = if after_retry {
        let bob = json!({ "_docID": m::r("bob"), "name": "Bob", "age": 3 });
        let carol = json!({ "_docID": m::r("carol"), "name": "Carol", "age": 4 });
        json!({
            "User": m::unordered(json!([alice, bob, carol])),
            "alice": [alice], "bob": [bob], "carol": [carol],
        })
    } else {
        json!({ "User": [alice], "alice": [alice], "bob": [], "carol": [] })
    };
    Request {
        request: r#"query {
            User { _docID name age }
            alice: User(filter: {name: {_eq: "Alice"}}) { _docID name age }
            bob: User(filter: {name: {_eq: "Bob"}}) { _docID name age }
            carol: User(filter: {name: {_eq: "Carol"}}) { _docID name age }
        }"#
        .into(),
        expected_data,
        ..Default::default()
    }
    .into()
}

// A lookup can skip an index entry whose document is gone. Check the scan
// before the retry can reclaim that entry, and again once Bob exists.
fn bob_index_fetches(expected: u64) -> Actions {
    Request {
        request: r#"query @explain(type: execute) { User(filter: {name: {_eq: "Bob"}}) { name } }"#
            .into(),
        expected_data: m::explain_scan(json!({ "indexFetches": expected })),
        ..Default::default()
    }
    .into()
}

fn rollback_and_retry(refused: Actions, retry: Actions) -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: "type User { name: String @index(unique: true) age: Int }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Alice", "age": 1 })),
            common: Common {
                capture: captures([("alice", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        check_users(false),
        refused,
        bob_index_fetches(0),
        check_users(false),
        retry,
        bob_index_fetches(1),
        check_users(true),
    ]
}

#[test]
#[mantra_macros::req_test("defra.index.unique.batch-rollback")]
fn graphql_add_rolls_back_on_a_late_unique_refusal() {
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(rollback_and_retry(
            Request {
                request: r#"mutation { add_User(input: [
                    {name: "Bob", age: 3}, {name: "Alice", age: 2}
                ]) { _docID } }"#
                    .into(),
                // Testo rejects GraphQL code expectations on Go, which reports only text.
                expected_error: Some(VIOLATION.into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_User(input: [
                    {name: "Bob", age: 3}, {name: "Carol", age: 4}
                ]) { _docID } }"#
                    .into(),
                expected_data: json!({ "add_User": m::length(2) }),
                common: Common {
                    capture: captures([
                        ("bob", "/data/add_User/0/_docID"),
                        ("carol", "/data/add_User/1/_docID"),
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ))
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.unique.batch-rollback")]
fn document_add_rolls_back_on_a_late_unique_refusal() {
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(rollback_and_retry(
            AddDoc {
                collection: "User".into(),
                docs: Some(vec![
                    json!({ "name": "Bob", "age": 3 }),
                    json!({ "name": "Alice", "age": 2 }),
                ]),
                expected_error: Some(VIOLATION.into()),
                expected_error_code: Some("UNIQUE_CONSTRAINT_VIOLATION".into()),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                docs: Some(vec![
                    json!({ "name": "Bob", "age": 3 }),
                    json!({ "name": "Carol", "age": 4 }),
                ]),
                expected_data: json!({ "docIDs": m::length(2) }),
                common: Common {
                    capture: captures([("bob", "/docIDs/0"), ("carol", "/docIDs/1")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ))
    }
    .execute();
}
