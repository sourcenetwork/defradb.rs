//! A hub started with `--tcp` (`defra.cli.hub.tcp`) takes plain TCP stream
//! carriers: it prints a `tcp://` ticket per listener, and a node naming it
//! keeps its byte streams to the hub on that carrier.
//!
//! The node names the hub by its TCP carrier ticket **alone** (`pinc_hubs`,
//! no UDP address in that ticket): its `pinc::Relay` has no UDP socket at all,
//! so there is no hub session, no tunnel and no hole punch to reach the hub
//! by, by construction — and a node that also names the hub's UDP ticket
//! reaches it that way, leaving `carriers_opened` at zero. What carries its
//! topics and its block fetches is the carrier. The scenario that needs a
//! carrier-less path is paired with a control that must carry nothing, so
//! neither passes by accident.

use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDoc, ConnectPeers, NewNode, Request,
    StartCliHub, WaitForCliHubCarriers,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

/// How long a replication is given before it counts as not happening.
const REPLICATION_TIMEOUT_MS: u64 = 20_000;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// A hub with one TCP listener, listing db0 and db1. Its carrier ticket is
/// captured as `hub_tcp` and its peer id as `hub_peer`; no scenario names its
/// UDP ticket, so none of them reaches it that way.
fn start_hub() -> Actions {
    StartCliHub {
        name: "hub".into(),
        members: vec![1, 2],
        tcp: true,
        common: Common {
            capture: captures([("hub_tcp", "/addresses/0"), ("hub_peer", "/peerId")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Node `dbN` (peer key seed N + 1) naming `hub`'s TCP carrier ticket
/// **alone**, so its only route to the hub is the carrier.
fn node(index: u8) -> Actions {
    NewNode {
        network: true,
        pinc_hubs: vec![Text::reference("hub_tcp")],
        peer_key_seed: Some(index + 1),
        common: on(&format!("db{index}")),
        ..Default::default()
    }
    .into()
}

/// db0 and db1 add and subscribe to `Users`, db0 creates John, and db1 ends
/// with `expected`.
fn replicate(expected: serde_json::Value) -> Vec<Actions> {
    let mut actions = Vec::new();
    for db in ["db0", "db1"] {
        actions.push(
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on(db),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollectionSubscription {
                collections: vec!["Users".into()],
                common: on(db),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "John" })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: expected,
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(REPLICATION_TIMEOUT_MS),
                    ..Default::default()
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

/// db1 reaches db0 by peer id alone: the hub's relay finds it.
fn by_peer_id() -> Actions {
    ConnectPeers {
        target: "db0".into(),
        by_id: true,
        common: on("db1"),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.cli.hub.tcp")]
fn a_node_with_only_a_tcp_hub_ticket_replicates_through_it() {
    let mut actions: Vec<Actions> = vec![start_hub(), node(0), node(1)];
    actions.push(by_peer_id());
    actions.extend(replicate(json!({ "Users": [{ "name": "John" }] })));
    // The hub served the streams itself: a document that arrived over UDP
    // alone would leave this at zero.
    actions.push(
        WaitForCliHubCarriers {
            name: "hub".into(),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

/// The control: a node naming the hub at a TCP address nothing listens on
/// starts but joins no topic. The failure is the carrier's doing: it is the
/// node's only route to the hub.
#[test]
#[mantra_macros::req_test("defra.cli.hub.tcp")]
fn a_dead_tcp_ticket_carries_nothing() {
    let refused = format!(
        " within 12s: the hubs may be unreachable, \
         or a closed hub may not list this node (peer id {}); if so, ask its operator to list \
         it with --member, or run the hub with --open",
        integration_test::scenario::identity::peer_id(2)
    );
    TestCase::from_actions(vec![
        start_hub(),
        NewNode {
            network: true,
            pinc_hubs: vec![Text::concat([
                Text::reference("hub_peer"),
                Text::from("@tcp://127.0.0.1:1"),
            ])],
            peer_key_seed: Some(2),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: vec!["Users".into()],
            expected_error: Some(refused),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
