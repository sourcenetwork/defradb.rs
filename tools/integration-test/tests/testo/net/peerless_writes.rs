//! A node with P2P on and no other peer accepts every write: creates, a
//! batched create (one field creating two documents from a list) and an
//! update all succeed and read back, as on Go (#2102), and none of their
//! broadcasts counts as failed. A peer subscribed to the
//! collection topic alone receives a write, which is no failed broadcast
//! either (#3388). The counters are defradb.rs's `p2p status`.

use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDoc, ConnectPeers, NewNode, Request,
    SyncCounters, WaitForPeersEvents, WaitForSync,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn request(node: &str, query: &str, expected: Value) -> Actions {
    Request {
        request: query.into(),
        expected_data: expected,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// `announced` broadcasts on `node` finished, and none of them failed.
fn no_failed_broadcast(node: &str, announced: u64) -> Actions {
    SyncCounters {
        at_most: [("broadcast_failed_total".to_owned(), 0)]
            .into_iter()
            .collect(),
        at_least: [("broadcast_announced_total".to_owned(), announced)]
            .into_iter()
            .collect(),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(10_000),
                interval_millis: Some(100),
            }),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.p2p.peerless_broadcast")]
fn writes_on_a_networked_node_with_no_peer_succeed() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type User { name: String  age: Int }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            request(
                "db0",
                r#"mutation {
                    a: add_User(input: [{name: "Ada", age: 36}, {name: "Dee", age: 29}]) { name }
                    b: add_User(input: {name: "Bob", age: 41}) { name }
                }"#,
                json!({
                    "a": [{ "name": "Ada" }, { "name": "Dee" }],
                    "b": [{ "name": "Bob" }],
                }),
            )
            .into(),
            request(
                "db0",
                r#"mutation { add_User(input: {name: "Cy", age: 7}) { name } }"#,
                json!({ "add_User": [{ "name": "Cy" }] }),
            )
            .into(),
            request(
                "db0",
                r#"mutation { update_User(filter: {name: {_eq: "Ada"}}, input: {age: 37}) { name age } }"#,
                json!({ "update_User": [{ "name": "Ada", "age": 37 }] }),
            )
            .into(),
            request(
                "db0",
                "query { User(order: {name: ASC}) { name age } }",
                json!({ "User": [
                    { "name": "Ada", "age": 37 },
                    { "name": "Bob", "age": 41 },
                    { "name": "Cy", "age": 7 },
                    { "name": "Dee", "age": 29 },
                ] }),
            )
            .into(),
            no_failed_broadcast("db0", 5).into(),
        ],
        without_db: true,
        ..Default::default()
    }
    .execute();
}

/// The document topic has no peer: the writer announces the write on the
/// collection topic, the second node receives it, and the write's broadcast
/// is not counted as failed.
#[test]
#[mantra_macros::req_test("defra.p2p.peerless_broadcast")]
fn writes_reach_a_peer_subscribed_to_the_collection_topic_alone() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type User { name: String  age: Int }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type User { name: String  age: Int }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db0".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollectionSubscription {
                collections: vec!["User".into()],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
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
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "Ada", "age": 36 })),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            WaitForSync {
                doc_id: Some(Text::reference("doc")),
                common: Common {
                    capture: captures([("head", "/cid")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            WaitForSync {
                doc_id: Some(Text::reference("doc")),
                cid: Some(Text::reference("head")),
                expected_data: json!({}),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            request(
                "db1",
                "query { User { name age } }",
                json!({ "User": [{ "name": "Ada", "age": 36 }] }),
            )
            .into(),
            no_failed_broadcast("db0", 1).into(),
        ],
        without_db: true,
        ..Default::default()
    }
    .execute();
}
