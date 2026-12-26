//! A node reached only through a relay hub serves a peer as one reached
//! directly (`defra.net.p2p_rpc.relay`). The caller sits on the IPv4 loopback
//! and the nodes it calls on the IPv6 one, both naming a hub that takes
//! members of either: neither has an address of the other it could send a
//! packet to, so what they say to each other can only go through the hub.
//! Only an embedding application calls a peer, so these run under the
//! in-process client.

use integration_test::actions::{
    Actions, AddDoc, Close, ConnectPeers, ConnectionPath, ExportFromPeer, NewNode, PeerOperation,
    ReachByPeerId, SignOnPeer, Start,
};
use integration_test::m;
use integration_test::scenario::identity::ED25519_IDENTITY_BASE;
use integration_test::scenario::{captures, Common};
use serde_json::{json, Value};

use super::p2p_rpc::{
    ask, holds, on, read, refused, request, result, run, subscribe, users, READ, STRANGER, WRITE,
};
use super::p2p_rpc_backup::{export_of, holds as holds_on, import, users_as};
use super::p2p_rpc_sign::{create, signed_by, SIGNATURES};

/// The identity that starts the target with node access control on, so it
/// owns it. Its key is Ed25519, so it can also sign what it writes.
const ORCHESTRATOR: u64 = ED25519_IDENTITY_BASE + 1;
const NOT_AUTHORIZED: &str = "not authorized to perform operation";

/// A node on one loopback family and the hub it names: the IPv6 one for the
/// nodes the caller reaches, the IPv4 one for the caller. A node with a seed
/// is one that serves: it has an identity of its own and signs its clients'
/// writes.
fn node(name: &str, ipv6: bool, seed: Option<u64>, development: bool) -> Actions {
    NewNode {
        network: true,
        dual_stack_relay: Some(ipv6),
        node_identity_seed: seed,
        development: seed.map(|_| development),
        enable_signing: seed.is_some(),
        start_args: match ipv6 {
            true => vec!["--pinc-bind-addr".into(), "::1".into()],
            false => Vec::new(),
        },
        common: on(name, None),
        ..Default::default()
    }
    .into()
}

/// A node on the IPv4 loopback and the relaying hub on it: two of them reach
/// each other at their addresses, so their path is direct. Needs nothing of
/// the host but IPv4.
fn direct_node(name: &str, seed: Option<u64>) -> Actions {
    NewNode {
        network: true,
        relay_hub: true,
        node_identity_seed: seed,
        development: seed.map(|_| false),
        enable_signing: seed.is_some(),
        common: on(name, None),
        ..Default::default()
    }
    .into()
}

/// The target, started again with node access control on and the
/// orchestrator, who starts it, as its owner.
fn owned_by_the_orchestrator() -> Vec<Actions> {
    vec![
        Close {
            keep_data: true,
            common: on("target", None),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            node_identity_seed: Some(1),
            common: on("target", Some(ORCHESTRATOR)),
            ..Default::default()
        }
        .into(),
    ]
}

/// A caller, and `target`, which the caller reaches by its peer ID alone.
fn relayed() -> Vec<Actions> {
    [
        vec![
            node("caller", false, None, false),
            node("target", true, Some(1), false),
        ],
        owned_by_the_orchestrator(),
        vec![by_peer_id("target"), users_as("target", Some(ORCHESTRATOR))],
    ]
    .concat()
}

fn by_peer_id(target: &str) -> Actions {
    ReachByPeerId {
        target: target.into(),
        ..Default::default()
    }
    .into()
}

/// The path the caller's connection to `target` takes now: through the hub,
/// with no address of the peer to report.
fn through_the_relay(target: &str) -> Actions {
    path(target, json!({ "path": "relay", "remoteAddress": null }))
}

fn path(target: &str, expected: Value) -> Actions {
    ConnectionPath {
        target: target.into(),
        expected_data: expected,
        common: on("caller", None),
        ..Default::default()
    }
    .into()
}

fn add_user(name: &str) -> Actions {
    request(
        Some(ORCHESTRATOR),
        &format!(r#"mutation {{ add_Users(input: [{{ name: "{name}" }}]) {{ name }} }}"#),
        json!({ "add_Users": [{ "name": name }] }),
    )
}

/// `request` run by `identity`, refused as a caller node access control does
/// not serve is.
fn denied(identity: Option<u64>, request: &str) -> Actions {
    refused(
        ask(identity, PeerOperation::Request(request.into())),
        NOT_AUTHORIZED,
    )
}

fn add_as_orchestrator(node: &str, name: &str) -> Actions {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "name": name })),
        common: on(node, Some(ORCHESTRATOR)),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.relay")]
fn a_node_with_no_direct_path_cannot_be_dialed_at_its_addresses() {
    run(vec![
        relayed(),
        vec![ConnectPeers {
            target: "target".into(),
            expected_error: Some(
                "failed to connect: transport error: dial: no address can be reached".into(),
            ),
            common: on("caller", None),
            ..Default::default()
        }
        .into()],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.relay")]
fn a_query_a_mutation_and_a_refusal_through_a_relay_answer_as_they_do_directly() {
    run(vec![
        relayed(),
        vec![
            request(
                Some(ORCHESTRATOR),
                WRITE,
                json!({ "add_Users": [{ "name": "Ada" }] }),
            ),
            request(Some(ORCHESTRATOR), READ, users(&["Ada"])),
            holds(Some(ORCHESTRATOR), READ, users(&["Ada"])),
            denied(Some(STRANGER), READ),
            denied(Some(STRANGER), WRITE),
            denied(None, READ),
            // What the refused writes would have added is not there.
            holds(Some(ORCHESTRATOR), READ, users(&["Ada"])),
            through_the_relay("target"),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.relay")]
fn a_subscription_through_a_relay_delivers_each_change() {
    run(vec![
        relayed(),
        vec![
            subscribe(Some(ORCHESTRATOR), "users"),
            add_user("Ada"),
            add_user("Grace"),
            read("users", vec![result("Ada"), result("Grace")]),
            // The stream is a place of its own, beside the calls.
            request(Some(ORCHESTRATOR), READ, users(&["Ada", "Grace"])),
            through_the_relay("target"),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.relay")]
fn a_write_the_peer_signs_through_a_relay_is_stored_with_its_signature() {
    run(vec![
        relayed(),
        vec![
            SignOnPeer {
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..on("caller", Some(ORCHESTRATOR))
                },
                ..create(
                    Some(ORCHESTRATOR),
                    "Ada",
                    json!({ "docID": m::same("doc"), "precomputedDocID": m::same("doc") }),
                )
            }
            .into(),
            holds(Some(ORCHESTRATOR), READ, users(&["Ada"])),
            // The target signs the writes of its own clients, and not this one.
            holds(
                Some(ORCHESTRATOR),
                SIGNATURES,
                signed_by(ORCHESTRATOR, &["name", "_C"]),
            ),
            through_the_relay("target"),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.relay")]
fn a_block_export_through_a_relay_imports_on_another_node_with_the_same_documents() {
    run(vec![
        relayed(),
        vec![
            node("mirror", true, Some(2), true),
            by_peer_id("mirror"),
            users_as("mirror", None),
            add_as_orchestrator("target", "Ada"),
            add_as_orchestrator("target", "Grace"),
            ExportFromPeer {
                common: on("caller", Some(ORCHESTRATOR)),
                ..export_of("full.car", &[], 2)
            }
            .into(),
            import("mirror", "full.car").into(),
            holds_on("mirror", &["Ada", "Grace"]),
            through_the_relay("target"),
            through_the_relay("mirror"),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.relay")]
fn a_node_reached_at_its_address_reports_a_direct_path() {
    run(vec![
        vec![direct_node("caller", None), direct_node("target", Some(1))],
        owned_by_the_orchestrator(),
        vec![
            users_as("target", Some(ORCHESTRATOR)),
            request(
                Some(ORCHESTRATOR),
                WRITE,
                json!({ "add_Users": [{ "name": "Ada" }] }),
            ),
            path(
                "target",
                json!({ "path": "direct", "remoteAddress": m::substring("127.0.0.1:") }),
            ),
        ],
    ]);
}
