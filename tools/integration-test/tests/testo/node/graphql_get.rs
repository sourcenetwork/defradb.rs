//! `GET /api/v0/graphql` runs reads only: a mutation sent as a GET is refused
//! before it runs, so nothing is written, while a query still answers
//! (`defra.http.graphql_get_read_only`, #3828). Go runs the mutation, so the
//! refusals diverge under go-http (`.github/testo/divergences.txt`).

use integration_test::actions::{AddCollection, AddDoc, GraphqlGet, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

const SDL: &str = "type User { name: String }";

/// The answer to a mutation sent as a GET: a 400 that says nothing ran.
fn refused() -> serde_json::Value {
    json!({
        "status": 400,
        "body": {
            "error": "mutations are not allowed over GET /graphql: send them with POST",
            "outcome": "aborted",
        },
    })
}

/// The collection holds no document: the refused mutation wrote nothing.
fn no_user_written() -> Request {
    Request {
        request: "query { User { name } }".into(),
        expected_data: json!({ "User": [] }),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.http.graphql_get_read_only")]
fn a_mutation_sent_as_a_get_is_refused_and_writes_nothing() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: SDL.into(),
                ..Default::default()
            }
            .into(),
            GraphqlGet {
                query: r#"mutation { add_User(input: {name: "Ana"}) { name } }"#.into(),
                expected_data: refused(),
                ..Default::default()
            }
            .into(),
            no_user_written().into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.http.graphql_get_read_only")]
fn a_mutation_selected_by_operation_name_in_a_get_is_refused_and_writes_nothing() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: SDL.into(),
                ..Default::default()
            }
            .into(),
            GraphqlGet {
                query: r#"query Read { User { name } } mutation Write { add_User(input: {name: "Ana"}) { name } }"#
                    .into(),
                operation_name: Some("Write".into()),
                expected_data: refused(),
                ..Default::default()
            }
            .into(),
            no_user_written().into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.http.graphql_get_read_only")]
fn a_query_sent_as_a_get_answers() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: SDL.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "Ana" })),
                ..Default::default()
            }
            .into(),
            GraphqlGet {
                query: r#"query Read { User { name } } mutation Write { add_User(input: {name: "Bo"}) { name } }"#
                    .into(),
                operation_name: Some("Read".into()),
                expected_data: json!({
                    "status": 200,
                    "body": m::object(json!({ "data": { "User": [{ "name": "Ana" }] } })),
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
