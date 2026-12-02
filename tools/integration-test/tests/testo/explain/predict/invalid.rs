//! Prediction-mode validation matches execution.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{AddCollection, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;

#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn invalid_request_is_rejected_like_execution() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query @explain(type: predict) { User { missing } }"#.into(),
                expected_error: Some("Cannot query field \"missing\" on type \"User\".".into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// An `add` input, or an `upsert`'s `add` input, naming an unknown field is
/// the prediction's error too: the prediction builds it as the run does and
/// writes nothing.
#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn invalid_mutation_input_is_rejected_like_execution() {
    const UNKNOWN: &str = "the given field does not exist. Name: unknownField";
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_User(input: {name: "A", unknownField: "x"}) { name } }"#
                    .into(),
                expected_error: Some(UNKNOWN.into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation @explain(type: predict) {
                    add_User(input: {name: "A", unknownField: "x"}) { name }
                }"#
                .into(),
                expected_error: Some(UNKNOWN.into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation {
                    upsert_User(filter: {name: {_eq: "A"}}, add: {name: "A", unknownField: "x"}, update: {name: "B"}) { name }
                }"#
                .into(),
                expected_error: Some("unknownField".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation @explain(type: predict) {
                    upsert_User(filter: {name: {_eq: "A"}}, add: {name: "A", unknownField: "x"}, update: {name: "B"}) { name }
                }"#
                .into(),
                expected_error: Some("unknownField".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { User { name } }"#.into(),
                expected_data: serde_json::json!({ "User": [] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
