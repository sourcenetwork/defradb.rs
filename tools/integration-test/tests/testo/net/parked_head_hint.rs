//! A head hint relayed from an origin the subscriber has no direct link to
//! waits for that origin to connect, then completes the sync.

use integration_test::actions::{
    Actions, ActivePeers, AddCollection, AddCollectionSubscription, AddDoc, ConnectPeers,
    DisconnectPeers, NewNode, PeerInfo, Request, SyncCounters, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Only pinc nodes keep the direct link to db0 away through peer exchange:
/// Go's libp2p redials it as soon as a list names it.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str) -> Actions {
    NewNode {
        network: true,
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn watched(name: &str) -> Actions {
    WaitForPeersEvents {
        start: true,
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn connect(from: &str, to: &str) -> Actions {
    ConnectPeers {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

fn connected(name: &str, peers: &[&str]) -> Actions {
    WaitForPeersEvents {
        connected: Some(peers.iter().map(|peer| (*peer).into()).collect()),
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn collection(name: &str) -> Actions {
    AddCollection {
        sdl: r#"
            type Users {
                Name: String
                Age: Int
            }
        "#
        .into(),
        common: on(name),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.net.head_hint.parked_until_routable")]
fn a_hint_from_an_unroutable_origin_is_replayed_when_it_connects() {
    let mut actions = Vec::new();
    for name in ["db0", "db1", "db2", "db3", "db4"] {
        actions.push(node(name));
        actions.push(collection(name));
    }
    // Capture the addresses db4's active-peer list would name if db0 had a
    // direct link to it.
    for (name, capture) in [("db0", "peer0"), ("db3", "peer3")] {
        actions.push(
            PeerInfo {
                common: Common {
                    capture: captures([(capture, "/addresses/0")]),
                    ..on(name)
                },
                ..Default::default()
            }
            .into(),
        );
    }
    for name in ["db0", "db1", "db2", "db3", "db4"] {
        actions.push(watched(name));
    }
    // db4 never holds a direct link to db0 while the hint is announced: db0
    // refuses db4, so peer exchange cannot connect them, while db0 still
    // reaches db4's collection topic through the hub. The hint arrives with
    // db0 as its authenticated origin and no route from db4 to it.
    actions.extend([
        DisconnectPeers {
            targets: vec!["db4".into()],
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        connect("db1", "db0"),
        connect("db2", "db1"),
        connect("db3", "db2"),
        connect("db4", "db3"),
        connected("db4", &["db3"]),
        WaitForPeersEvents {
            peers_learned: Some(vec!["db3".into()]),
            common: on("db4"),
            ..Default::default()
        }
        .into(),
        // The peer list's discovery dials landed or failed by now; db0 refuses
        // db4, so db4 reaches its chain neighbor db3 but has no direct link to
        // db0.
        ActivePeers {
            expected_data: json!({
                "addresses": m::all(json!([
                    m::contains(json!([m::r("peer3")])),
                    m::not(m::contains(json!([m::r("peer0")]))),
                ]))
            }),
            common: on("db4"),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: vec!["Users".into()],
            common: on("db4"),
            ..Default::default()
        }
        .into(),
    ]);

    // db0's write reaches db4 only as a relayed hint whose origin is not
    // routable: db4 parks it and creates no durable fetch obligation.
    actions.extend([
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "Name": "John", "Age": 21 })),
            common: Common {
                capture: captures([("doc0_0", "/docID")]),
                retry: true,
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc0_0")),
            common: Common {
                capture: captures([("head0", "/cid")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        SyncCounters {
            at_least: [("gossip_hints_parked_total".into(), 1)].into(),
            at_most: [("pending_dag_registered".into(), 0)].into(),
            common: Common {
                eventually: Some(Default::default()),
                ..on("db4")
            },
            ..Default::default()
        }
        .into(),
    ]);

    // Lifting the disconnect lets db0 connect to db4, so db4 replays the
    // parked hint and fetches and merges the head.
    actions.extend([
        ConnectPeers {
            target: "db4".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        connected("db4", &["db0"]),
        WaitForSync {
            doc_id: Some(Text::reference("doc0_0")),
            cid: Some(Text::reference("head0")),
            expected_data: json!({}),
            common: on("db4"),
            ..Default::default()
        }
        .into(),
        SyncCounters {
            at_least: [("gossip_hints_replayed_total".into(), 1)].into(),
            common: Common {
                eventually: Some(Default::default()),
                ..on("db4")
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"
                query {
                    Users {
                        Age
                    }
                }
            "#
            .into(),
            expected_data: json!({ "Users": [{ "Age": 21 }] }),
            common: on("db4"),
            ..Default::default()
        }
        .into(),
    ]);

    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        without_db: true,
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}
