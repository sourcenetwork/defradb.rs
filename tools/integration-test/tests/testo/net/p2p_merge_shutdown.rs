//! A node's shutdown stops the merges P2P handed to its worker pool before
//! its database closes (`defra.p2p.shutdown_merges`): a replicated merge
//! held in the embedder's merge validator ends while the database is still
//! open, its block stays pending, and the restarted node merges the
//! document. Rust nodes only: the hold is a Rust embedder's merge validator.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddReplicator, ExpectHeldMergesEnded, HoldMerges, NewNode,
    ReleaseMerges, Request, Restart, WaitForPeersEvents, WaitForSync, WaitMergeHeld,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn users(node: &str) -> ActionInstance<Actions> {
    AddCollection {
        sdl: r#"
            type Users {
                name: String
            }
        "#
        .into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn watch(node: &str) -> ActionInstance<Actions> {
    WaitForPeersEvents {
        start: true,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// The clients whose nodes are Rust ones.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

#[test]
#[mantra_macros::req_test("defra.p2p.shutdown_merges")]
fn a_replicated_merge_held_at_shutdown_ends_before_the_close_and_merges_after_a_restart() {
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
                database_dir: Some("".into()),
                hold_merges: Some(Box::new(HoldMerges("Users".into()))),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            users("db0"),
            users("db1"),
            watch("db0"),
            watch("db1"),
            AddReplicator {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John" })),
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
            // db1's replication merge of the document waits on a verdict
            // that does not come while db1 stops.
            WaitMergeHeld {
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            Restart {
                stop: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            ExpectHeldMergesEnded {
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            // The stopped merge kept the block pending: once the hold lets
            // merges through, the restarted db1 merges the document.
            Restart {
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            watch("db1"),
            ReleaseMerges {
                common: on("db1"),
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
            Request {
                request: r#"
                    query {
                        Users {
                            name
                        }
                    }
                "#
                .into(),
                expected_data: json!({ "Users": [{ "name": "John" }] }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        without_db: true,
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}
