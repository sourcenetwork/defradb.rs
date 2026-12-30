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

/// A hub with one WebSocket listener, listing db0, db1 and db2. Its UDP ticket is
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
        members: vec![1, 2, 3],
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

/// db0 and `to` add and subscribe to `Users`, db0 creates John, and `to` gets
/// him.
fn replicate(to: &str) -> Vec<Actions> {
    let mut actions = Vec::new();
    for db in ["db0", to] {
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
            expected_data: json!({ "Users": [{ "name": "John" }] }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(REPLICATION_TIMEOUT_MS),
                    ..Default::default()
                }),
                ..on(to)
            },
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

/// `from` dials db0 by peer id alone, which only the hub's relay can find;
/// with `expected_error` the dial fails.
fn by_peer_id(from: &str, expected_error: Option<&str>) -> Actions {
    ConnectPeers {
        target: "db0".into(),
        by_id: true,
        expected_error: expected_error.map(Into::into),
        common: on(from),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.cli.hub.ws")]
#[mantra_macros::req_test("defra.cli.pinc.hub_carriers")]
fn a_hub_with_ws_serves_its_carrier_and_its_members_replicate_through_it() {
    let mut actions: Vec<Actions> = vec![start_hub(false), node(0, false), node(1, false)];
    actions.push(by_peer_id("db1", None));
    actions.extend(replicate("db1"));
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

/// The control: db1 names the hub at a carrier address nothing listens on, its
/// only route to the hub. It starts, but no hub confirms its topic join and it
/// cannot dial db0, while db2, naming the live carrier, gets the document. So
/// when db1 is queried the hub has already carried the document once, and
/// db1's missing copy is not one still on its way.
#[test]
#[mantra_macros::req_test("defra.cli.hub.ws")]
fn a_dead_carrier_ticket_carries_no_document() {
    let mut actions = vec![
        start_hub(false),
        node(0, false),
        node(2, false),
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
    ];
    actions.extend([
        by_peer_id("db1", Some("failed to connect")),
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: vec!["Users".into()],
            expected_error: Some("no pinc hub confirmed".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        by_peer_id("db2", None),
    ]);
    actions.extend(replicate("db2"));
    actions.push(
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cli.hub.ws.tls")]
fn a_wss_hub_with_its_certificate_trusted_replicates_a_document() {
    let mut actions: Vec<Actions> = vec![start_hub(true), node(0, true), node(1, true)];
    actions.push(by_peer_id("db1", None));
    actions.extend(replicate("db1"));
    actions.push(
        WaitForCliHubCarriers {
            name: "hub".into(),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}
