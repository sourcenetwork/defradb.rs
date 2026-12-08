//! Where a node's pinc endpoint binds when it names no bind: an embedder on
//! loopback, `defradb start` on loopback on port 9171.

use integration_test::actions::{
    AddCollection, AddDoc, AddReplicator, NewNode, PeerInfo, Request, Restart, WaitForPeersEvents,
    WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// db1 is started as `defradb start --pinc-bind-addr 127.0.0.1` is, with no
/// port, and restarted the same way: it binds 9171 both times, so db0's
/// replicator reaches it at the address it was given before the restart,
/// with no new connect.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.default_port")]
fn a_cli_node_restarted_on_the_default_port_is_reached_by_its_replicator() {
    let users = || AddCollection {
        sdl: "type Users { Name: String }".into(),
        ..Default::default()
    };
    TestCase::from_actions(vec![
        NewNode {
            network: true,
            database_dir: Some(String::new()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            start_args: vec!["--pinc-bind-addr".into(), "127.0.0.1".into()],
            cli_default_port: true,
            database_dir: Some(String::new()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        PeerInfo {
            expected_data: json!({ "addresses": [m::substring("@127.0.0.1:9171")] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            common: on("db0"),
            ..users()
        }
        .into(),
        AddCollection {
            common: on("db1"),
            ..users()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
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
        Restart {
            stop: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Restart {
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        PeerInfo {
            expected_data: json!({ "addresses": [m::substring("@127.0.0.1:9171")] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "Name": "John" })),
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
        Request {
            request: "query { Users { Name } }".into(),
            expected_data: json!({ "Users": [{ "Name": "John" }] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// A node keeping `defra-node`'s default bind binds loopback, as `defradb
/// start` does: its peer info lists a loopback address, which a node bound
/// on every interface never lists.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.embedder_bind")]
fn a_node_that_names_no_bind_binds_loopback() {
    TestCase::from_actions(vec![
        NewNode {
            network: true,
            default_pinc_bind: true,
            ..Default::default()
        }
        .into(),
        PeerInfo {
            expected_data: json!({ "addresses": [m::substring("@127.0.0.1:")] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
