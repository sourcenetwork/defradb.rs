//! A host admits and revokes peers while the node runs
//! (`defra.node.p2p_peer_admission`).
//!
//! `AllowStreamPeer` and `DenyStreamPeer` call `Node::allow_p2p_peer` and
//! `Node::deny_p2p_peer`, and are Rust embedder calls with no HTTP, CLI or Go
//! surface, so these pin the in-process client. The harness skips them for
//! every other client before any action runs, rather than reaching
//! `NewStreamNode` with `unsupported op`.
//!
//! The C exports `defra_p2p_allow_peer` and `defra_p2p_deny_peer` reach the
//! same `P2POperations` methods through `p2p-adapter`'s `peer::allow_peer` and
//! `peer::deny_peer`, and add the `admission_peer` check before them: an id the
//! startup allowlist would refuse is refused there with its message. That check
//! is the C edge's alone, so the FFI crate's unit tests cover it, not these.

use integration_test::actions::stream::{Handler, ProtocolSpec, StreamNodeSpec};
use integration_test::actions::{
    Actions, AllowStreamPeer, DenyStreamPeer, NewStreamNode, OpenStream,
};
use integration_test::scenario::{Common, Eventually};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str, stream: StreamNodeSpec) -> Actions {
    NewStreamNode {
        stream,
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn echo() -> ProtocolSpec {
    ProtocolSpec {
        tag: "/test/echo/1".into(),
        handler: Handler::Echo,
        ..Default::default()
    }
}

/// A node that serves [`echo`] and, with `explicit_allowlist`, admits only the
/// peers it was handed at runtime. The C API cannot spell that empty list
/// (`pinc_allowed_peers` empty means "admit everyone"), so this is the one
/// client that can start a node admitting nobody.
fn serving(name: &str, explicit_allowlist: bool) -> Actions {
    node(
        name,
        StreamNodeSpec {
            protocols: vec![echo()],
            explicit_allowlist,
            ..Default::default()
        },
    )
}

fn peer(name: &str) -> Actions {
    node(name, StreamNodeSpec::default())
}

fn open(from: &str, to: &str) -> OpenStream {
    OpenStream {
        target: to.into(),
        protocol: echo(),
        request: "ping".into(),
        common: on(from),
        ..Default::default()
    }
}

fn reply() -> Value {
    json!({ "reply": { "peer": "opener", "request": "ping" } })
}

/// `from` is served by `to`, once the admission it is waiting for lands.
fn served(from: &str, to: &str) -> Actions {
    OpenStream {
        expected_data: reply(),
        common: Common {
            eventually: Some(Eventually::default()),
            ..on(from)
        },
        ..open(from, to)
    }
    .into()
}

fn refused(from: &str, to: &str) -> Actions {
    OpenStream {
        expected_error: Some("stream failed".into()),
        ..open(from, to)
    }
    .into()
}

fn allow(node: &str, target: &str) -> Actions {
    AllowStreamPeer {
        target: target.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn deny(node: &str, target: &str) -> Actions {
    DenyStreamPeer {
        target: target.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// A node started with an empty allowlist refuses a peer, admits it at runtime
/// without a restart, and still refuses every other peer.
#[test]
#[mantra_macros::req_test("defra.node.p2p_peer_admission")]
fn an_empty_allowlist_admits_a_peer_at_runtime_and_still_refuses_the_rest() {
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(vec![
            serving("db0", true),
            peer("db1"),
            peer("db2"),
            refused("db1", "db0"),
            refused("db2", "db0"),
            allow("db0", "db1"),
            served("db1", "db0"),
            refused("db2", "db0"),
        ])
    }
    .execute();
}

/// Denying a served peer cuts it off, and admitting it again lifts the bar: a
/// node that admits every peer by its allowlist keeps the denial until this
/// call, and then drops it.
#[test]
#[mantra_macros::req_test("defra.node.p2p_peer_admission")]
fn admitting_a_denied_peer_again_lifts_the_denial() {
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(vec![
            serving("db0", false),
            peer("db1"),
            served("db1", "db0"),
            deny("db0", "db1"),
            refused("db1", "db0"),
            allow("db0", "db1"),
            served("db1", "db0"),
        ])
    }
    .execute();
}
