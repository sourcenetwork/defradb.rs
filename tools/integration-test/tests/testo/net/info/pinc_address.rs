//! The shape of the addresses a node's peer info and active peers list.

use integration_test::actions::{ActivePeers, ConnectPeers, NewNode, PeerInfo};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::json;

/// A node bound on loopback lists its one address as a pinc address
/// (`<peer id>@<ip>:<port>`, never a libp2p multiaddr such as
/// `/ip4/<ip>/tcp/<port>/p2p/<peer id>`), and
/// each node of a connected pair lists the other as a pinc address in its
/// active peers.
#[test]
#[mantra_macros::req_test("defra.net.peers.pinc_address")]
fn peer_info_and_active_peers_list_pinc_addresses() {
    TestCase::from_actions(vec![
        NewNode {
            network: true,
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            common: Common {
                node: Some("db1".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PeerInfo {
            expected_data: json!({ "addresses": [m::hybrid_pinc_address()] }),
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db0".into(),
            common: Common {
                node: Some("db1".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        ActivePeers {
            expected_data: json!({ "addresses": [m::hybrid_pinc_address()] }),
            common: Common {
                node: Some("db1".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        ActivePeers {
            expected_data: json!({ "addresses": [m::hybrid_pinc_address()] }),
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
