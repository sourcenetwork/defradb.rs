//! Generated from the conformance scenarios of tests/integration/txn/request_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{AddCollection, Request, TxnBegin, TxnCommit, TxnDiscard};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.txn.docs.commit-visible", "defra.txn.commit-outcome")]
fn txn_request_with_commit_succeeds() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Users {
                        name: String
                        age: Int
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            TxnBegin {
                ..Default::default()
            }
            .into(),
            Request {
                txn: Some(0),
                request: r#"
                    mutation {
                        add_Users(input: [
                            { name: "John", age: 27 }
                        ]) {
                            _docID
                        }
                    }
                "#
                .into(),
                expected_data: json!({ "add_Users": [{ "_docID": m::same("createdDocID") }] }),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            TxnBegin {
                read_only: true,
                ..Default::default()
            }
            .into(),
            Request {
                txn: Some(1),
                request: r#"
                    query {
                        Users {
                            _docID
                            name
                            age
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "Users": [{ "_docID": m::same("createdDocID"), "age": 27, "name": "John" }],
                }),
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 1,
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.txn.docs.uncommitted-invisible")]
fn txn_request_without_commit_empty_results() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Users {
                        name: String
                        age: Int
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            TxnBegin {
                ..Default::default()
            }
            .into(),
            Request {
                txn: Some(0),
                request: r#"
                    mutation {
                        add_Users(input: [
                            { name: "John", age: 27 }
                        ]) {
                            _docID
                        }
                    }
                "#
                .into(),
                expected_data: json!({ "add_Users": [{ "_docID": m::doc_id() }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Users {
                            _docID
                            name
                            age
                        }
                    }
                "#
                .into(),
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 0,
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
