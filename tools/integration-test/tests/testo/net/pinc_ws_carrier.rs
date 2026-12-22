//! A hub started with `--ws` (`defra.cli.hub.ws`) takes WebSocket stream
//! carriers: it prints a `ws://` ticket per listener, and a node naming it
//! keeps its byte streams to the hub on that carrier.
//!
//! The node names the hub by its carrier ticket **alone** (`pinc_hubs`, no
//! UDP address in that ticket): its `pinc::Relay` has no UDP socket at all, so
//! there is no hub session, no tunnel and no hole punch to reach the hub by,
//! by construction. What carries its topics and its block fetches is the
//! carrier. Each scenario that needs a carrier-less path is paired with a
//! control that must carry nothing, so neither passes by accident.
//!
//! The TLS pair adds the other half: a `wss://` hub and a node trusting its
//! self-signed certificate through `--pinc-hub-ca`.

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

/// A hub with one WebSocket listener, listing db0 and db1. Its UDP ticket is
/// captured as `hub`, its carrier ticket as `hub_ws` and, with `ca`, its
/// certificate path as `hub_ca`.
fn start_hub(ca: bool) -> Actions {
    let capture = match ca {
        true => captures([
            ("hub", "/address"),
            ("hub_ws", "/addresses/0"),
            ("hub_peer", "/peerId"),
            ("hub_ca", "/ca"),
        ]),
        false => captures([
            ("hub", "/address"),
            ("hub_ws", "/addresses/0"),
            ("hub_peer", "/peerId"),
        ]),
    };
    StartCliHub {
        name: "hub".into(),
        members: vec![1, 2],
        ws: true,
        ws_tls: ca,
        common: Common {
            capture,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Node `dbN` (peer key seed N + 1) naming `hub`'s carrier ticket **alone**,
/// so its only route to the hub is the carrier, trusting `ca` when that
/// carrier is `wss://`.
fn node(index: u8, ca: bool) -> Actions {
    NewNode {
        network: true,
        pinc_hubs: vec![Text::reference("hub_ws")],
        pinc_hub_ca: ca.then(|| Box::new(Text::reference("hub_ca"))),
        peer_key_seed: Some(index + 1),
        common: on(&format!("db{index}")),
        ..Default::default()
    }
    .into()
}

/// db0 and db1 add and subscribe to `Users`, db0 creates John, and db1 ends
/// with `expected`, which it is given until then to reach.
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
#[mantra_macros::req_test("defra.cli.hub.ws")]
#[mantra_macros::req_test("defra.cli.pinc.hub_carriers")]
fn a_hub_with_ws_serves_its_carrier_and_its_members_replicate_through_it() {
    let mut actions: Vec<Actions> = vec![start_hub(false), node(0, false), node(1, false)];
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

/// The control: a node naming the hub at a carrier address nothing listens
/// on starts but joins no topic. The failure is the carrier's doing: it is
/// the node's only route to the hub.
#[test]
#[mantra_macros::req_test("defra.cli.hub.ws")]
fn a_dead_carrier_ticket_carries_no_document() {
    let refused = format!(
        " within 12s: the hubs may be unreachable, \
         or a closed hub may not list this node (peer id {}); if so, ask its operator to list \
         it with --member, or run the hub with --open",
        integration_test::scenario::identity::peer_id(2)
    );
    TestCase::from_actions(vec![
        start_hub(false),
        NewNode {
            network: true,
            pinc_hubs: vec![Text::concat([
                Text::reference("hub_peer"),
                Text::from("@ws://127.0.0.1:1"),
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

#[test]
#[mantra_macros::req_test("defra.cli.hub.ws.tls")]
fn a_wss_hub_with_its_certificate_trusted_replicates_a_document() {
    let mut actions: Vec<Actions> = vec![start_hub(true), node(0, true), node(1, true)];
    actions.push(by_peer_id());
    actions.extend(replicate(json!({ "Users": [{ "name": "John" }] })));
    actions.push(
        WaitForCliHubCarriers {
            name: "hub".into(),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}
