//! A unique lookup returns one of the live documents that replicated the same value.

use integration_test::actions::{
    Actions, AddCollection, ConnectPeers, DeleteDoc, NewNode, Request, SyncDocs, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

// The unsigned creates below fix the public ID order independently of arrival order.
const WINNER: &str = "bae-0dd8fc64-0dc2-54f5-b156-52e560dff6f3";
const LOSER: &str = "bae-f2895d11-b901-58b7-843c-61b2ecc65816";
const THIRD: &str = r#"mutation { add_User(input: {name: "alice", age: 1}) { age } }"#;
const ALICE: &str = r#"query { User(filter: {name: {_eq: "alice"}}) { _docID } }"#;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn request(node: &str, query: &str, expected_data: Value) -> Actions {
    Request {
        request: query.into(),
        expected_data,
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn rename(node: &str, id: &str, name: &str) -> Actions {
    UpdateDoc {
        collection: "User".into(),
        doc_id: id.into(),
        doc_map: json!({ "name": name }),
        expected_data: json!({}),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn delete(node: &str, id: &str) -> Actions {
    DeleteDoc {
        collection: "User".into(),
        doc_id: id.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn sync(node: &str, id: &str) -> Actions {
    SyncDocs {
        collection: "User".into(),
        doc_ids: vec![id.into()],
        concurrency: 1,
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn winner_first(node: &str) -> [Actions; 3] {
    [
        request(
            node,
            r#"mutation { add_User(input: {name: "alice", age: 2}) { _docID } }"#,
            json!({ "add_User": [{ "_docID": WINNER }] }),
        ),
        ConnectPeers {
            target: "db1".into(),
            common: on(node),
            ..Default::default()
        }
        .into(),
        sync(node, LOSER),
    ]
}

fn only_alice(node: &str, id: &str) -> Actions {
    request(node, ALICE, json!({ "User": [{ "_docID": id }] }))
}

fn refused(node: &str) -> Actions {
    Request {
        request: THIRD.into(),
        expected_error: Some("can not index a doc's field(s) that violates unique index".into()),
        common: on(node),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.index.unique_survivor")]
fn a_unique_lookup_promotes_the_surviving_document() {
    let mut actions = Vec::new();
    for node in ["db0", "db1", "db2"] {
        actions.push(
            NewNode {
                network: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: "type User { name: String @index(unique: true) age: Int }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(request(
        "db1",
        r#"mutation { add_User(input: {name: "bob", age: 3}) { _docID } }"#,
        json!({ "add_User": [{ "_docID": LOSER }] }),
    ));
    actions.push(rename("db1", LOSER, "alice"));
    // No subscriptions: each sync waits for just the requested document to merge.
    // db1 gets the smaller ID last, while db0 is still its only peer.
    actions.extend(winner_first("db0"));
    actions.push(sync("db1", WINNER));
    actions.extend(winner_first("db2"));
    for node in ["db0", "db1", "db2"] {
        actions.push(request(
            node,
            "query { User { _docID name } }",
            json!({ "User": m::unordered(json!([
                { "_docID": WINNER, "name": "alice" },
                { "_docID": LOSER, "name": "alice" },
            ])) }),
        ));
        actions.push(only_alice(node, WINNER));
    }
    actions.extend([
        request(
            "db0",
            r#"query @explain(type: execute) { User(filter: {name: {_eq: "alice"}}) { _docID } }"#,
            m::explain_scan(json!({ "indexFetches": 1 })),
        ),
        refused("db0"),
        delete("db0", WINNER),
        only_alice("db0", LOSER),
        refused("db0"),
        delete("db0", LOSER),
        request("db0", ALICE, json!({ "User": [] })),
        request("db0", THIRD, json!({ "add_User": [{ "age": 1 }] })),
        request(
            "db0",
            r#"query { User(filter: {name: {_eq: "alice"}}) { age } }"#,
            json!({ "User": [{ "age": 1 }] }),
        ),
        rename("db1", WINNER, "carol"),
        only_alice("db1", LOSER),
        request(
            "db1",
            r#"query { User(filter: {name: {_eq: "carol"}}) { _docID } }"#,
            json!({ "User": [{ "_docID": WINNER }] }),
        ),
        refused("db1"),
        delete("db2", LOSER),
        request(
            "db2",
            "query { User { _docID } }",
            json!({ "User": [{ "_docID": WINNER }] }),
        ),
        only_alice("db2", WINNER),
        refused("db2"),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
