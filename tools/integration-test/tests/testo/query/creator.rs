//! `_creator`: the DID that signed a document's first block, read from the
//! document's own blocks.

use integration_test::actions::{
    AddCollection, AddDoc, AddReplicator, ConnectPeers, NewNode, Request, UpdateDoc,
    WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

type Action = ActionInstance<integration_test::actions::Actions>;

/// `_creator` is defradb.rs's own field; Go has none.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const USERS: &str = "type Users { name: String }";

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn users(node: &str) -> Action {
    AddCollection {
        sdl: USERS.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn add_john(common: Common) -> Action {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "name": "John" })),
        common: Common {
            retry: true,
            capture: captures([("doc", "/docID")]),
            ..common
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.query.simple.creator")]
fn an_unsigned_document_has_no_creator() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: USERS.into(),
                ..Default::default()
            }
            .into(),
            add_john(Common::default()),
            Request {
                request: "query { Users { name _creator } }".into(),
                expected_data: json!({ "Users": [{ "name": "John", "_creator": null }] }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// The node signs the create; the creator is the node's DID, wherever the
/// field is selected, and an update leaves it as it was.
#[test]
#[mantra_macros::req_test("defra.query.simple.creator")]
fn a_signed_document_names_its_signer_through_every_selection() {
    let creator = || m::r("creator");
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                enable_signing: true,
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: USERS.into(),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                ..Default::default()
            }
            .into(),
            add_john(Common::default()),
            Request {
                request: "query { Users { name _creator } }".into(),
                expected_data: json!({
                    "Users": [{ "name": "John", "_creator": m::substring("did:key:") }],
                }),
                common: Common {
                    capture: captures([("creator", "/data/Users/0/_creator")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("doc"),
                doc_map: json!({ "name": "Johnny" }),
                common: Common {
                    retry: true,
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query {
                    Users {
                        id: _docID
                        by: _creator
                        again: _creator
                    }
                    grouped: Users(groupBy: [name]) {
                        name
                        GROUP { _creator }
                    }
                }"#
                .into(),
                expected_data: json!({
                    "Users": [{ "id": m::r("doc"), "by": creator(), "again": creator() }],
                    "grouped": [{ "name": "Johnny", "GROUP": [{ "_creator": creator() }] }],
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation {
                    update_Users(input: { name: "John" }) { name _creator }
                }"#
                .into(),
                expected_data: json!({
                    "update_Users": [{ "name": "John", "_creator": creator() }],
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { _cursor { Users(first: 1) { name _creator } } }".into(),
                expected_data: json!({
                    "_cursor": { "Users": [{ "name": "John", "_creator": creator() }] },
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation {
                    add_Users(input: { name: "Jane" }) { name by: _creator }
                }"#
                .into(),
                expected_data: json!({ "add_Users": [{ "name": "Jane", "by": creator() }] }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// A related document's creator, on both sides of a relation.
#[test]
#[mantra_macros::req_test("defra.query.simple.creator")]
fn a_related_document_names_its_own_creator() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                enable_signing: true,
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Author { name: String books: [Book] } type Book { name: String author: Author }"
                    .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Author(input: { name: "Ann" }) { _docID _creator } }"#
                    .into(),
                expected_data: json!({
                    "add_Author": [{ "_docID": m::doc_id(), "_creator": m::substring("did:key:") }],
                }),
                common: Common {
                    capture: captures([
                        ("author", "/data/add_Author/0/_docID"),
                        ("creator", "/data/add_Author/0/_creator"),
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::concat([
                    Text::from(r#"mutation { add_Book(input: { name: "B", author: ""#),
                    Text::reference("author"),
                    Text::from(r#"" }) { name } }"#),
                ]),
                expected_data: json!({ "add_Book": [{ "name": "B" }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query {
                    Book { name author { name _creator } }
                    Author { name books { name _creator } }
                }"#
                .into(),
                expected_data: json!({
                    "Book": [{ "name": "B", "author": { "name": "Ann", "_creator": m::r("creator") } }],
                    "Author": [{ "name": "Ann", "books": [{ "name": "B", "_creator": m::r("creator") }] }],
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

/// A replica on another node shows the creator its first block names.
#[test]
#[mantra_macros::req_test("defra.query.simple.creator")]
fn a_replica_shows_the_same_creator() {
    let node = |name: &str, signing: bool| -> Action {
        NewNode {
            network: true,
            enable_signing: signing,
            common: on(name),
            ..Default::default()
        }
        .into()
    };
    let creator_on = |expected: serde_json::Value, common: Common| -> Action {
        Request {
            request: "query { Users { name _creator } }".into(),
            expected_data: json!({ "Users": [{ "name": "John", "_creator": expected }] }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(30_000),
                    interval_millis: Some(100),
                }),
                ..common
            },
            ..Default::default()
        }
        .into()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            node("db0", true),
            node("db1", false),
            users("db0"),
            users("db1"),
            WaitForPeersEvents {
                start: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddReplicator {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            add_john(on("db0")),
            creator_on(
                m::substring("did:key:"),
                Common {
                    capture: captures([("creator", "/data/Users/0/_creator")]),
                    ..on("db0")
                },
            ),
            creator_on(m::r("creator"), on("db1")),
        ],
        without_db: true,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp]),
        ..Default::default()
    }
    .execute();
}
