//! Adding collections only when they are missing, so an app can add its
//! schema on every start.

use integration_test::actions::{AddCollection, AddDoc, GetCollections, Request, TxnBegin};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const USERS: &str = "type Users { name: String @index age: Int }";

/// Captures the active `Users` version as `users`.
fn capture_users() -> GetCollections {
    GetCollections {
        collection_name: Some("Users".into()),
        common: Common {
            capture: captures([("users", "/collections/0/VersionID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.missing")]
fn a_missing_collection_is_added() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: USERS.into(),
                if_missing: true,
                expected_results: json!({
                    "collections": [m::object(json!({ "Name": "Users", "IsActive": true }))],
                }),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John", "age": 21 })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name age } }".into(),
                expected_data: json!({ "Users": [{ "name": "John", "age": 21 }] }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.same")]
fn a_same_collection_is_kept_and_returned() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: USERS.into(),
                ..Default::default()
            }
            .into(),
            capture_users().into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John", "age": 21 })),
                ..Default::default()
            }
            .into(),
            AddCollection {
                // The same definition, written in another order and spacing.
                sdl: "type Users {\n  age: Int\n  name: String @index\n}".into(),
                if_missing: true,
                expected_results: json!({
                    "collections": [m::object(json!({
                        "Name": "Users",
                        "VersionID": m::r("users"),
                    }))],
                }),
                ..Default::default()
            }
            .into(),
            GetCollections {
                get_inactive: Some(true),
                expected_data: json!({
                    "collections": [m::object(json!({ "VersionID": m::r("users") }))],
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name age } }".into(),
                expected_data: json!({ "Users": [{ "name": "John", "age": 21 }] }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.different")]
fn a_different_collection_fails_and_changes_nothing() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: USERS.into(),
                ..Default::default()
            }
            .into(),
            capture_users().into(),
            AddCollection {
                // The index is gone: a different definition.
                sdl: "type Users { name: String age: Int }".into(),
                if_missing: true,
                expected_error: Some(
                    "collection already exists with a different definition. Name: Users".into(),
                ),
                expected_http_status: Some(409),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String age: Float }".into(),
                if_missing: true,
                expected_error: Some(
                    "collection already exists with a different definition. Name: Users".into(),
                ),
                ..Default::default()
            }
            .into(),
            GetCollections {
                get_inactive: Some(true),
                expected_data: json!({
                    "collections": [m::object(json!({ "VersionID": m::r("users") }))],
                }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.partial")]
fn missing_collections_are_added_beside_a_kept_one() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Author { name: String }".into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Author".into()),
                common: Common {
                    capture: captures([("author", "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Author { name: String }\ntype Book { title: String author: Author }"
                    .into(),
                if_missing: true,
                expected_results: json!({
                    "collections": [
                        m::object(json!({ "Name": "Author", "VersionID": m::r("author") })),
                        m::object(json!({ "Name": "Book" })),
                    ],
                }),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Tolstoy" })),
                common: Common {
                    capture: captures([("tolstoy", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": "War and Peace", "author": m::r("tolstoy") })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Book { title author { name } } }".into(),
                expected_data: json!({
                    "Book": [{ "title": "War and Peace", "author": { "name": "Tolstoy" } }],
                }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.same")]
fn a_same_collection_is_kept_in_a_transaction() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: USERS.into(),
                ..Default::default()
            }
            .into(),
            capture_users().into(),
            TxnBegin {
                ..Default::default()
            }
            .into(),
            AddCollection {
                txn: Some(0),
                sdl: USERS.into(),
                if_missing: true,
                expected_results: json!({
                    "collections": [m::object(json!({
                        "Name": "Users",
                        "VersionID": m::r("users"),
                    }))],
                }),
                ..Default::default()
            }
            .into(),
            AddCollection {
                txn: Some(0),
                sdl: "type Users { name: String }".into(),
                if_missing: true,
                expected_error: Some(
                    "collection already exists with a different definition. Name: Users".into(),
                ),
                expected_http_status: Some(409),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}
