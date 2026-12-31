//! A node's own P2P network, run from a peer (`defra.net.p2p_rpc`): each
//! operation answers what the same node's HTTP API answers to the same
//! identity. The target serves HTTP beside P2P.

use integration_test::actions::{
    Actions, AddDoc, CallPeer, Close, NewNode, PeerInfo, PeerOperation, Start,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually};
use serde_json::{json, Value};

use super::p2p_rpc::{add_users, ask, holds, nodes_with, on, run};

const OWNER: u64 = 2;
const STRANGER: u64 = 3;
const NOBODY: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";

/// The target, and the addresses of the other nodes.
fn target() -> Vec<Actions> {
    let mut steps = nodes_with(
        true,
        NewNode {
            serve_http: true,
            ..Default::default()
        },
    );
    steps.push(
        PeerInfo {
            common: Common {
                capture: captures([("other", "/addresses/0")]),
                ..on("other", None)
            },
            ..Default::default()
        }
        .into(),
    );
    steps.push(
        PeerInfo {
            id_only: true,
            common: Common {
                capture: captures([("otherID", "/peerID")]),
                ..on("other", None)
            },
            ..Default::default()
        }
        .into(),
    );
    steps
}

fn network(identity: Option<u64>, operation: Value) -> CallPeer {
    ask(
        identity,
        PeerOperation::ApiJson(json!({ "Network": operation })),
    )
}

/// An operation P2P alone runs.
fn changes(operation: Value) -> Actions {
    network(None, operation).into()
}

/// An operation both APIs answer with `data`.
fn answers(operation: Value, data: Value) -> Actions {
    CallPeer {
        expected_data: data,
        same_as_http: true,
        ..network(None, operation)
    }
    .into()
}

/// An operation both APIs refuse with `status` and a message holding `error`.
fn refuses(identity: Option<u64>, operation: Value, status: u16, error: &str) -> Actions {
    CallPeer {
        expected_error: Some(error.into()),
        expected_refusal: json!({ "status": status }),
        same_as_http: true,
        ..network(identity, operation)
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.network")]
fn a_peer_reads_a_nodes_network_and_connects_it() {
    let other = json!([{ "$ref": "other" }]);
    let details = |peer: Value| json!({ "PeerDetails": { "peer_id": peer } });
    run(vec![
        target(),
        vec![
            answers(json!("PeerInfo"), m::nonempty()),
            answers(
                json!("ShareableAddress"),
                json!({ "address": m::nonempty_string() }),
            ),
            CallPeer {
                expected_data: m::nonempty(),
                ..network(None, json!("SyncStatus"))
            }
            .into(),
            answers(json!("ActivePeers"), m::length(1)),
            answers(json!({ "Connect": { "addresses": other } }), Value::Null),
            answers(json!("ActivePeers"), m::length(2)),
            CallPeer {
                expected_data: m::nonempty(),
                ..network(None, details(json!({ "$ref": "otherID" })))
            }
            .into(),
            answers(json!({ "Disconnect": { "addresses": other } }), Value::Null),
            answers(json!("ActivePeers"), m::length(1)),
            refuses(None, details(json!("a/b")), 400, "canonical raw ID"),
            refuses(None, details(json!("?a=%#")), 400, "invalid peer ID"),
            refuses(
                None,
                json!({ "Connect": { "addresses": [] } }),
                400,
                "addresses cannot be empty",
            ),
            refuses(
                None,
                json!({ "Connect": { "addresses": ["nowhere"] } }),
                400,
                "address",
            ),
            refuses(
                None,
                json!({ "Disconnect": { "addresses": [" "] } }),
                400,
                "addresses cannot be empty",
            ),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.network")]
fn a_peer_chooses_the_collections_and_documents_a_node_follows() {
    let ada = json!([{ "$ref": "ada" }]);
    let sync = |collection: &str, timeout: &str| {
        json!({ "SyncDocuments": {
            "collection": collection, "doc_ids": [{ "$ref": "ada" }], "timeout": timeout,
        }})
    };
    run(vec![
        target(),
        vec![
            add_users(None),
            ada_added(),
            answers(json!("ListP2pCollections"), json!([])),
            answers(
                json!({ "AddP2pCollections": { "names": ["Users"] } }),
                Value::Null,
            ),
            answers(json!("ListP2pCollections"), json!(["Users"])),
            refuses(
                None,
                json!({ "AddP2pCollections": { "names": ["None"] } }),
                404,
                "collection not found. Name: None",
            ),
            answers(
                json!({ "DeleteP2pCollections": { "names": ["Users"] } }),
                Value::Null,
            ),
            answers(json!("ListP2pCollections"), json!([])),
            answers(json!("ListP2pDocuments"), json!([])),
            answers(
                json!({ "AddP2pDocuments": { "doc_ids": ada } }),
                Value::Null,
            ),
            answers(json!("ListP2pDocuments"), json!([m::r("ada")])),
            refuses(
                None,
                json!({ "AddP2pDocuments": { "doc_ids": ["ada"] } }),
                400,
                "malformed document ID",
            ),
            answers(
                json!({ "DeleteP2pDocuments": { "doc_ids": ada } }),
                Value::Null,
            ),
            answers(json!("ListP2pDocuments"), json!([])),
            refuses(
                None,
                sync("Users", "5"),
                400,
                "time: invalid duration \"5\"",
            ),
            refuses(None, sync("None", "5s"), 404, "None"),
            refuses(
                None,
                json!({ "SyncBranchableCollection": { "collection_id": "none" } }),
                404,
                "none",
            ),
            answers(
                json!({ "SyncCollectionVersions": { "version_ids": [] } }),
                Value::Null,
            ),
            refuses(
                None,
                json!({ "SyncCollectionVersions": { "version_ids": ["none"] } }),
                400,
                "invalid cid",
            ),
        ],
    ]);
}

fn ada_added() -> Actions {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "name": "Ada" })),
        common: Common {
            capture: captures([("ada", "/docID")]),
            ..on("target", None)
        },
        ..Default::default()
    }
    .into()
}

/// A replicator set up from a third node pushes what the target holds.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.network")]
fn a_peer_makes_a_node_replicate_to_another() {
    let to_other = |collection: &str, filters: Value| {
        json!({ "AddReplicator": {
            "addresses": [{ "$ref": "other" }],
            "collections": [collection],
            "filters": filters,
        }})
    };
    let delete = |collections: Value| json!({ "DeleteReplicator": { "id": { "$ref": "otherID" }, "collections": collections } });
    let mut users_on_other = add_users(None);
    if let Actions::AddCollection(step) = &mut users_on_other {
        step.common.node = Some("other".into());
    }
    run(vec![
        target(),
        vec![
            add_users(None),
            users_on_other,
            ada_added(),
            answers(json!("ListReplicators"), json!([])),
            refuses(
                None,
                to_other("None", json!({})),
                404,
                "collection not found. Name: None",
            ),
            refuses(
                None,
                to_other(
                    "Users",
                    json!({ "Books": { "Field": "name", "Value": "Ada" } }),
                ),
                400,
                "replication filter collection 'Books' was not requested",
            ),
            changes(to_other("Users", json!({}))),
            answers(json!("ListReplicators"), m::length(1)),
            holds_on_other(),
            changes(delete(json!([]))),
            answers(json!("ListReplicators"), json!([])),
        ],
    ]);
}

fn holds_on_other() -> Actions {
    match holds(
        None,
        "query { Users { name } }",
        json!({ "Users": [{ "name": "Ada" }] }),
    ) {
        Actions::Request(mut read) => {
            read.common.node = Some("other".into());
            read.common.eventually = Some(Eventually {
                timeout_millis: Some(30_000),
                interval_millis: Some(100),
            });
            read.into()
        }
        other => panic!("not a request: {other:?}"),
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.network")]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving")]
fn a_nodes_network_needs_its_permissions() {
    let denied =
        |permission: &str| format!("not authorized to perform operation. Permission: {permission}");
    let replicate = json!({ "AddReplicator": {
        "addresses": [{ "$ref": "other" }], "collections": ["Users"],
    }});
    let mut steps = target();
    steps.extend([
        Close {
            keep_data: true,
            common: on("target", None),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            node_identity_seed: Some(1),
            common: on("target", Some(OWNER)),
            ..Default::default()
        }
        .into(),
        add_users(Some(OWNER)),
        refuses(
            Some(STRANGER),
            json!("PeerInfo"),
            401,
            &denied("get-p2p-peer-info"),
        ),
        refuses(
            Some(STRANGER),
            json!("SyncStatus"),
            401,
            &denied("get-p2p-peer-info"),
        ),
        refuses(
            Some(STRANGER),
            replicate.clone(),
            401,
            &denied("add-p2p-replicator"),
        ),
        refuses(None, replicate, 401, &denied("add-p2p-replicator")),
        refuses(
            Some(STRANGER),
            json!({ "SyncBranchableCollection": { "collection_id": "none" } }),
            401,
            &denied("sync-p2p-branchable-collection"),
        ),
        CallPeer {
            expected_data: json!([]),
            same_as_http: true,
            ..network(Some(OWNER), json!("ListReplicators"))
        }
        .into(),
        CallPeer {
            same_as_http: true,
            ..network(
                Some(OWNER),
                json!({ "DeleteReplicator": { "id": NOBODY, "collections": [] } }),
            )
        }
        .into(),
    ]);
    run(vec![steps]);
}
