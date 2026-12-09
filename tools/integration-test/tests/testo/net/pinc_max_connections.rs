//! A node's pinc connection limit (`net.pinc_max_connections`): with its
//! table full, the next peer is refused and no open session is closed.

use integration_test::actions::{ActivePeers, ConnectPeers, NewNode, PeerInfo};
use integration_test::m;
use integration_test::nodes::ProcessBinary;
use integration_test::scenario::{captures, Common, Eventually};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// db0 is the `defradb start --pinc-max-connections 2` process, so the flag
/// goes through the CLI's own P2P setup. Its hub takes one of the two
/// slots, db1 the other: db2's connect is refused, and db0 still lists db1
/// alone. db0 is reached by URL: rust-http and cli only.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.max_connections")]
fn a_node_with_a_full_table_refuses_the_next_peer() {
    TestCase {
        actions: vec![
            NewNode {
                start_args: vec![
                    "--pinc-max-connections".into(),
                    "2".into(),
                    // A process node asks for no P2P by default, and this one
                    // must be reachable by its peers.
                    "--no-p2p=false".into(),
                ],
                process: Some(ProcessBinary::Rust),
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
            PeerInfo {
                common: Common {
                    capture: captures([("peer1", "/addresses/0")]),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db2"),
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db0".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            ActivePeers {
                expected_data: json!({ "addresses": [m::r("peer1")] }),
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(5_000),
                        ..Default::default()
                    }),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db0".into(),
                expected_error: Some("failed to connect: timeout dialing ".into()),
                common: on("db2"),
                ..Default::default()
            }
            .into(),
            ActivePeers {
                expected_data: json!({ "addresses": [m::r("peer1")] }),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
