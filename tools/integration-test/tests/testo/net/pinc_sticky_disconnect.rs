//! Over pinc a `DisconnectPeers` sticks on both sides (#3510): the node that
//! ran it refuses the peer whichever side dials, the peer does not dial it
//! back, and only an explicit connect or a replicator lifts it. Rust nodes
//! only: under go-http the nodes are Go's libp2p nodes, which keep no such gate.

use integration_test::actions::{
    Actions, ActivePeers, AddCollection, AddDoc, AddReplicator, ConnectPeers, DisconnectPeers,
    NewNode, PeerInfo, Restart, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn info(name: &str, peer: &str) -> Actions {
    PeerInfo {
        common: Common {
            capture: captures([(peer, "/addresses/0")]),
            ..on(name)
        },
        ..Default::default()
    }
    .into()
}

fn node(name: &str, peer: &str) -> [Actions; 2] {
    [
        NewNode {
            network: true,
            common: on(name),
            ..Default::default()
        }
        .into(),
        info(name, peer),
    ]
}

fn watch(name: &str) -> Actions {
    WaitForPeersEvents {
        start: true,
        common: on(name),
        ..Default::default()
    }
    .into()
}

/// Wait until `name` read a peer exchange list from each of `from` and every
/// discovery dial the list scheduled landed or failed.
fn learned(name: &str, from: &[&str]) -> Actions {
    WaitForPeersEvents {
        peers_learned: Some(from.iter().map(|peer| (*peer).into()).collect()),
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

fn disconnect(from: &str, to: &[&str]) -> Actions {
    DisconnectPeers {
        targets: to.iter().map(|peer| (*peer).into()).collect(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// Wait until `name` observes a connection from each of `peers`.
fn connected(name: &str, peers: &[&str]) -> Actions {
    WaitForPeersEvents {
        connected: Some(peers.iter().map(|peer| (*peer).into()).collect()),
        common: on(name),
        ..Default::default()
    }
    .into()
}

/// Wait until `name` observes each of `peers` lose its last connection.
fn disconnected(name: &str, peers: &[&str]) -> Actions {
    WaitForPeersEvents {
        disconnected: Some(peers.iter().map(|peer| (*peer).into()).collect()),
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn peers(name: &str, addresses: &[&str]) -> Actions {
    let addresses: Vec<_> = addresses.iter().map(|peer| m::r(peer)).collect();
    ActivePeers {
        expected_data: json!({ "addresses": m::unordered(json!(addresses)) }),
        common: on(name),
        ..Default::default()
    }
    .into()
}

/// The clients whose nodes are Rust (pinc) ones.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn execute(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        actions: actions.into_iter().map(Into::into).collect(),
        without_db: true,
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// db1 disconnects db0 and db2, which had met through db1's list. A new
/// node, db3, connects db1 and then db0: its list names db1 to db0, and,
/// once db0's list sends it to db2, names db1 to db2. Neither dials db1
/// back. A last node, db4, meets db0's peers through db0's list and then
/// connects db1: its list names db0 and db2 to db1, which dials neither.
#[test]
#[mantra_macros::req_test("defra.net.peers.sticky_disconnect.pinc_both_sides")]
fn a_disconnected_peer_is_not_dialed_back_from_either_side() {
    let mut actions = Vec::new();
    for (name, peer) in [("db0", "peer0"), ("db1", "peer1"), ("db2", "peer2")] {
        actions.extend(node(name, peer));
        actions.push(watch(name));
    }
    actions.extend([
        connect("db1", "db0"),
        connect("db1", "db2"),
        peers("db1", &["peer0", "peer2"]),
        learned("db2", &["db1"]),
        connected("db0", &["db1", "db2"]),
        disconnect("db1", &["db0", "db2"]),
        disconnected("db0", &["db1"]),
        disconnected("db2", &["db1"]),
    ]);
    actions.extend(node("db3", "peer3"));
    actions.extend([
        watch("db3"),
        connect("db3", "db1"),
        connect("db3", "db0"),
        // db3's list names db1 to db0; db0's names db2 to db3, which dials
        // it and names db1 to db2.
        learned("db0", &["db3"]),
        learned("db3", &["db0"]),
        learned("db2", &["db3"]),
        connected("db1", &["db3"]),
        connected("db0", &["db3"]),
        connected("db2", &["db3"]),
        peers("db3", &["peer0", "peer1", "peer2"]),
        peers("db1", &["peer3"]),
        peers("db0", &["peer2", "peer3"]),
        peers("db2", &["peer0", "peer3"]),
    ]);
    actions.extend(node("db4", "peer4"));
    actions.extend([
        watch("db4"),
        connect("db4", "db0"),
        learned("db4", &["db0"]),
        connect("db4", "db1"),
        learned("db1", &["db4"]),
        connected("db1", &["db4"]),
        connected("db0", &["db4"]),
        peers("db1", &["peer3", "peer4"]),
        peers("db0", &["peer2", "peer3", "peer4"]),
    ]);
    execute(integration_test::scenario_id!(), actions);
}

/// db1 disconnects db0; db0's own `ConnectPeers` to db1 is refused, and db1
/// lists no peer.
#[test]
#[mantra_macros::req_test("defra.net.peers.sticky_disconnect.pinc_inbound_refused")]
fn a_disconnected_peer_cannot_connect_back() {
    let mut actions = Vec::new();
    actions.extend(node("db0", "peer0"));
    actions.extend(node("db1", "peer1"));
    actions.extend([
        watch("db0"),
        connect("db1", "db0"),
        connected("db0", &["db1"]),
        peers("db1", &["peer0"]),
        disconnect("db1", &["db0"]),
        disconnected("db0", &["db1"]),
        ConnectPeers {
            target: "db1".into(),
            expected_error: Some(
                "failed to connect: transport error: dial: connection closed: the peer closed during the handshake"
                    .into(),
            ),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        peers("db1", &[]),
        peers("db0", &[]),
    ]);
    execute(integration_test::scenario_id!(), actions);
}

/// db0 dials db1; db1 disconnects db0, whose own `ConnectPeers` back is
/// refused. This is the same case with the original dial direction flipped.
#[test]
#[mantra_macros::req_test("defra.net.peers.sticky_disconnect.pinc_inbound_refused")]
fn a_peer_that_dialed_in_cannot_connect_back_after_being_disconnected() {
    let mut actions = Vec::new();
    actions.extend(node("db0", "peer0"));
    actions.extend(node("db1", "peer1"));
    actions.extend([
        connect("db0", "db1"),
        peers("db1", &["peer0"]),
        disconnect("db1", &["db0"]),
        ConnectPeers {
            target: "db1".into(),
            expected_error: Some(
                "failed to connect: transport error: dial: connection closed: the peer closed during the handshake"
                    .into(),
            ),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        peers("db1", &[]),
        peers("db0", &[]),
    ]);
    execute(integration_test::scenario_id!(), actions);
}

/// db1 disconnects db0, then connects to it again: both list each other.
#[test]
#[mantra_macros::req_test("defra.net.peers.sticky_disconnect.pinc_lift")]
fn an_explicit_connect_lifts_a_disconnect() {
    let mut actions = Vec::new();
    actions.extend(node("db0", "peer0"));
    actions.extend(node("db1", "peer1"));
    actions.extend([
        watch("db0"),
        connect("db1", "db0"),
        connected("db0", &["db1"]),
        disconnect("db1", &["db0"]),
        disconnected("db0", &["db1"]),
        peers("db1", &[]),
        connect("db1", "db0"),
        connected("db0", &["db1"]),
        peers("db1", &["peer0"]),
        peers("db0", &["peer1"]),
    ]);
    execute(integration_test::scenario_id!(), actions);
}

/// db0 disconnects db1, then names it in a replicator: the two connect again
/// and a document db0 creates reaches db1.
#[test]
#[mantra_macros::req_test("defra.net.peers.sticky_disconnect.pinc_lift")]
fn a_replicator_lifts_a_disconnect() {
    let mut actions = Vec::new();
    actions.extend(node("db0", "peer0"));
    actions.extend(node("db1", "peer1"));
    for name in ["db0", "db1"] {
        actions.push(
            AddCollection {
                sdl: "type Note { text: String }".into(),
                common: on(name),
                ..Default::default()
            }
            .into(),
        );
        actions.push(watch(name));
    }
    actions.extend([
        connect("db0", "db1"),
        connected("db1", &["db0"]),
        disconnect("db0", &["db1"]),
        disconnected("db1", &["db0"]),
        peers("db0", &[]),
        AddReplicator {
            target: "db1".into(),
            collections: vec!["Note".into()],
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "text": "after the lift" })),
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
        connected("db1", &["db0"]),
        peers("db0", &["peer1"]),
        peers("db1", &["peer0"]),
    ]);
    execute(integration_test::scenario_id!(), actions);
}

/// db2, which keeps its store and so its peer key on disk, stops, dropping
/// its link to db0, and starts again as the same peer. A new node, db3,
/// connects db2 and then db0, so db0 hears of db2 again from db3's list, and
/// the two are linked again: the drop kept neither away.
#[test]
#[mantra_macros::req_test("defra.net.peers.sticky_disconnect.pinc_drop_quiets_nothing")]
fn a_restarted_peer_is_dialed_back() {
    let mut actions = Vec::new();
    actions.extend(node("db0", "peer0"));
    actions.extend([
        NewNode {
            network: true,
            database_dir: Some("".into()),
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        info("db2", "peer2"),
        PeerInfo {
            id_only: true,
            common: Common {
                capture: captures([("peer2_id", "/peerID")]),
                ..on("db2")
            },
            ..Default::default()
        }
        .into(),
        watch("db0"),
        connect("db2", "db0"),
        connected("db0", &["db2"]),
        peers("db0", &["peer2"]),
        Restart {
            stop: true,
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        Restart {
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        info("db2", "peer2_restarted"),
        PeerInfo {
            id_only: true,
            expected_data: json!({ "peerID": m::r("peer2_id") }),
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        disconnected("db0", &["db2"]),
    ]);
    actions.extend(node("db3", "peer3"));
    actions.extend([
        connect("db3", "db2"),
        connect("db3", "db0"),
        learned("db0", &["db3"]),
        connected("db0", &["db2", "db3"]),
        peers("db0", &["peer2_restarted", "peer3"]),
    ]);
    execute(integration_test::scenario_id!(), actions);
}
