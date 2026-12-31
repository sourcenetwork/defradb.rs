//! A node's own operations, run from a peer (`defra.net.p2p_rpc.node`): each
//! one answers what the same node's HTTP API answers to the same identity.
//! The target serves HTTP beside P2P.

use integration_test::actions::{
    Actions, AddDoc, CallPeer, Close, GetCollections, NewNode, Purge, Request, Start,
};
use integration_test::m;
use integration_test::nodes::ProcessBinary;
use integration_test::scenario::identity::{did, private_key_hex};
use integration_test::scenario::{captures, Common};
use serde_json::{json, Value};

use super::p2p_rpc::{add_users, ask, nodes_with, on, run};

const OWNER: u64 = 2;
const STRANGER: u64 = 3;
const NOBODY: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
/// A CID that is well formed and names no block.
const NO_BLOCK: &str = "bafyreigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";

/// The target, serving HTTP, in or out of development mode.
fn target(development: bool, no_purge_handler: bool) -> Vec<Actions> {
    nodes_with(
        development,
        NewNode {
            serve_http: true,
            no_purge_handler,
            ..Default::default()
        },
    )
}

fn node(identity: Option<u64>, operation: Value) -> CallPeer {
    ask(
        identity,
        integration_test::actions::PeerOperation::ApiJson(json!({ "Node": operation })),
    )
}

/// An operation both APIs answer with `data`.
fn answers(operation: Value, data: Value) -> Actions {
    answers_as(None, operation, data)
}

fn answers_as(identity: Option<u64>, operation: Value, data: Value) -> Actions {
    CallPeer {
        expected_data: data,
        same_as_http: true,
        ..node(identity, operation)
    }
    .into()
}

/// An operation both APIs refuse with `status` and a message holding `error`.
fn refuses(identity: Option<u64>, operation: Value, status: u16, error: &str) -> Actions {
    CallPeer {
        expected_error: Some(error.into()),
        expected_refusal: json!({ "status": status }),
        same_as_http: true,
        ..node(identity, operation)
    }
    .into()
}

/// An operation P2P alone refuses, with `status`.
fn refuses_alone(operation: Value, status: u16, error: &str) -> Actions {
    CallPeer {
        expected_error: Some(error.into()),
        expected_refusal: json!({ "status": status }),
        ..node(None, operation)
    }
    .into()
}

/// An operation the peer refuses with `status` that is not one of the node
/// API: it is sent as written, so the refusal is the peer's and not a failure
/// to read the operation here.
fn refuses_raw(operation: Value, status: u16, error: &str) -> Actions {
    CallPeer {
        expected_error: Some(error.into()),
        expected_refusal: json!({ "status": status }),
        ..ask(
            None,
            integration_test::actions::PeerOperation::Raw(json!({ "Node": operation })),
        )
    }
    .into()
}

fn capture(operation: Value, name: &str, path: &str) -> Actions {
    CallPeer {
        common: Common {
            capture: captures([(name, path)]),
            ..on("caller", None)
        },
        ..node(None, operation)
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
fn a_peer_reads_what_a_node_reports_of_itself() {
    run(vec![
        target(true, false),
        vec![
            add_users(None),
            answers(json!("Version"), m::nonempty()),
            answers(json!("Schema"), m::nonempty()),
            answers(
                json!("Identity"),
                json!({ "PublicKey": m::nonempty_string(), "DID": m::nonempty_string() }),
            ),
            refuses(None, json!("Options"), 404, "node options not available"),
            answers(
                json!({ "StorageStats": { "versions": false } }),
                m::nonempty(),
            ),
            answers(
                json!({ "StorageStats": { "versions": true } }),
                m::nonempty(),
            ),
            answers(json!("Dump"), m::nonempty()),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
fn a_peer_reads_and_verifies_a_signed_block() {
    let verify = |cid: Value, key: Value, key_type: Value| json!({ "VerifyBlockSignature": { "cid": cid, "public_key": key, "key_type": key_type } });
    let head = json!({ "$ref": "head" });
    let signer = json!({ "$ref": "signer" });
    run(vec![
        target(true, false),
        vec![
            add_users(None),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                common: Common {
                    capture: captures([("ada", "/docID")]),
                    ..on("target", None)
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: integration_test::scenario::Text::concat([
                    r#"query { _commits(docID: ""#.into(),
                    integration_test::scenario::Text::reference("ada"),
                    r#"", filter: {fieldName: {_eq: "_C"}}) { cid } }"#.into(),
                ]),
                common: Common {
                    capture: captures([("head", "/data/_commits/0/cid")]),
                    ..on("target", None)
                },
                ..Default::default()
            }
            .into(),
            capture(json!("Identity"), "signer", "/PublicKey"),
            answers(
                json!({ "SignedBlock": { "cid": head } }),
                json!({ "cid": head, "block": m::nonempty_string(), "signature": m::nonempty_string() }),
            ),
            answers(
                verify(head.clone(), signer.clone(), json!(null)),
                Value::Null,
            ),
            answers(
                verify(head.clone(), signer.clone(), json!("secp256k1")),
                Value::Null,
            ),
            refuses(
                None,
                verify(head.clone(), json!(NOBODY), json!("ed25519")),
                400,
                "signature was created by a different key",
            ),
            refuses(
                None,
                verify(head.clone(), signer, json!("rsa")),
                400,
                "unsupported key type: rsa",
            ),
            refuses(
                None,
                verify(json!("not a cid"), json!(NOBODY), json!("ed25519")),
                400,
                "invalid CID",
            ),
            refuses(
                None,
                json!({ "SignedBlock": { "cid": "not a cid" } }),
                400,
                "invalid CID",
            ),
            refuses(
                None,
                json!({ "SignedBlock": { "cid": NO_BLOCK } }),
                400,
                "could not find",
            ),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
#[mantra_macros::req_test("defra.net.p2p_rpc.signing")]
fn a_peer_verifies_a_batch_signature_as_http_does() {
    let batch = |cids: Value| {
        json!({ "VerifyBatch": {
            "sig_type": "EdDSA",
            "identity": NOBODY,
            "value": "00".repeat(64),
            "merkle_root": "00".repeat(32),
            "cid_count": 1,
            "cids": cids,
        }})
    };
    run(vec![
        target(true, false),
        vec![
            // Signed over the root of the one CID with NOBODY's key.
            answers(
                json!({ "VerifyBatch": {
                    "sig_type": "EdDSA",
                    "identity": NOBODY,
                    "value": "4f8af8d9cadfb9a032e718283c24133d24399b755d9380b67ed76ee16722af10\
                              d5e323a395494168752500b3b7baef16e8874ea89ac0133fee278d56b10b5c03",
                    "merkle_root": "6a10df550367cda9c10d445c4087ce6d7dd979091c11f5a354f85898aa5a41b5",
                    "cid_count": 1,
                    "cids": [NO_BLOCK],
                }}),
                Value::Null,
            ),
            refuses(None, batch(json!(["not a cid"])), 400, "invalid CID"),
            refuses(
                None,
                batch(json!([NO_BLOCK])),
                400,
                "batch signature verification failed",
            ),
            refuses(None, batch(json!([])), 500, "batch verify failed"),
            refuses_raw(
                json!({ "VerifyBatch": {
                    "sig_type": "EdDSA", "identity": NOBODY, "value": "00", "merkle_root": "00",
                    "cid_count": 0, "cids": [], "extra": true,
                }}),
                400,
                "unknown field `extra`",
            ),
            refuses_alone(
                json!("StartBatch"),
                400,
                "the node does not sign writes received over P2P",
            ),
            refuses_alone(
                json!("SignBatch"),
                400,
                "the node does not sign writes received over P2P",
            ),
        ],
    ]);
}

/// The target's purge, asked by the caller, and the empty store it leaves.
fn purge_from_a_peer() -> Vec<Actions> {
    vec![
        Purge {
            from_peer: Some("caller".into()),
            common: on("target", None),
            ..Default::default()
        }
        .into(),
        GetCollections {
            expected_data: json!({ "collections": [] }),
            common: on("target", None),
            ..Default::default()
        }
        .into(),
    ]
}

/// A purge is decided as over HTTP: an accepted one reaches the node's
/// application once, whichever API repeats it, and wipes the store; a node
/// outside development mode or without a handler refuses it.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
fn a_peer_asks_a_node_to_purge_as_http_does() {
    run(vec![
        target(true, false),
        vec![add_users(None)],
        purge_from_a_peer(),
    ]);
    run(vec![
        target(true, true),
        vec![refuses(None, json!("Purge"), 501, "purge handler")],
    ]);
    let mut outside = target(false, false);
    outside.extend(enable_nac());
    outside.push(refuses(
        Some(OWNER),
        json!("Purge"),
        403,
        "development mode is disabled",
    ));
    outside.push(refuses(
        Some(OWNER),
        json!("Dump"),
        403,
        "dump is only available in development mode",
    ));
    run(vec![outside]);
}

/// `defradb start` tells a peer its options as it tells an HTTP caller, and a
/// peer's purge restarts it with an empty store.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
fn defradb_start_tells_a_peer_its_options_and_purges_for_it() {
    run(vec![
        vec![
            NewNode {
                network: true,
                common: on("caller", None),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                process: Some(ProcessBinary::Rust),
                development: Some(true),
                start_args: vec!["--identity".into(), private_key_hex(OWNER).into()],
                common: on("target", None),
                ..Default::default()
            }
            .into(),
            add_users(None),
            answers(json!("Options"), m::nonempty()),
            answers(json!("Identity"), m::nonempty()),
        ],
        purge_from_a_peer(),
    ]);
}

/// The target, started again with node access control on for [`OWNER`].
fn enable_nac() -> Vec<Actions> {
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
            common: on("target", Some(OWNER)),
            ..Default::default()
        }
        .into(),
    ]
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving")]
fn a_nodes_own_operations_need_their_permissions() {
    let denied =
        |permission: &str| format!("not authorized to perform operation. Permission: {permission}");
    let mut steps = target(true, false);
    steps.extend(enable_nac());
    steps.extend([
        add_users(Some(OWNER)),
        // What needs no permission of a caller the node knows nothing of.
        answers_as(Some(STRANGER), json!("Version"), m::nonempty()),
        answers_as(None, json!("Version"), m::nonempty()),
        refuses(
            Some(STRANGER),
            json!("Schema"),
            401,
            &denied("get-collection"),
        ),
        refuses(
            Some(STRANGER),
            json!({ "StorageStats": { "versions": false } }),
            401,
            &denied("read-document"),
        ),
        refuses(Some(STRANGER), json!("Dump"), 401, &denied("read-document")),
        refuses(
            Some(STRANGER),
            json!({ "SignedBlock": { "cid": NO_BLOCK } }),
            401,
            &denied("verify-signature"),
        ),
        refuses(
            Some(STRANGER),
            json!("Purge"),
            401,
            &denied("get-collection"),
        ),
        refuses(None, json!("Purge"), 401, &denied("get-collection")),
        // Reading collections alone lets no one purge.
        CallPeer {
            expected_data: json!({ "ExistedAlready": false }),
            ..ask(
                Some(OWNER),
                integration_test::actions::PeerOperation::ApiJson(json!({ "Access": {
                    "AddNodeRelationship": {
                        "Relation": "get-collection",
                        "TargetActor": did(STRANGER),
                    },
                }})),
            )
        }
        .into(),
        answers_as(Some(STRANGER), json!("Schema"), m::nonempty()),
        refuses(
            Some(STRANGER),
            json!("Purge"),
            401,
            &denied("update-document"),
        ),
        answers_as(Some(OWNER), json!("Schema"), m::nonempty()),
        answers_as(Some(OWNER), json!("Dump"), m::nonempty()),
        answers_as(
            Some(OWNER),
            json!({ "StorageStats": { "versions": false } }),
            m::nonempty(),
        ),
    ]);
    run(vec![steps]);
}

/// A node's own operations have no form in a transaction: one that names a
/// transaction is refused, and the transaction is as it was.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions")]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
fn a_node_operation_names_no_transaction() {
    let in_txn = |operation: Value, error: &str| -> Actions {
        CallPeer {
            txn: Some(0),
            expected_error: Some(error.into()),
            expected_refusal: json!({ "status": 400 }),
            ..node(None, operation)
        }
        .into()
    };
    run(vec![
        target(true, false),
        vec![
            ask(None, integration_test::actions::PeerOperation::Begin).into(),
            in_txn(
                json!("Version"),
                "this node operation cannot run in a transaction",
            ),
            in_txn(
                json!("Schema"),
                "this node operation cannot run in a transaction",
            ),
            in_txn(
                json!({ "StorageStats": { "versions": false } }),
                "storage statistics do not run in a transaction",
            ),
            CallPeer {
                txn: Some(0),
                expected_data: json!({}),
                ..ask(None, integration_test::actions::PeerOperation::Discard)
            }
            .into(),
        ],
    ]);
}
