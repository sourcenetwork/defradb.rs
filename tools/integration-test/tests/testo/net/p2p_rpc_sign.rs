//! A peer signs its own writes on the stream of its call
//! (`defra.net.p2p_rpc.client_sign`). Only an embedding application calls a
//! peer, so these run under the in-process client.

use integration_test::actions::{
    Actions, CallPeer, NewNode, PeerOperation, SignOnPeer, SignedWrite,
};
use integration_test::m;
use integration_test::scenario::identity::{signing_config, ED25519_IDENTITY_BASE};
use integration_test::scenario::{captures, Common, Text};
use serde_json::{json, Value};

use super::p2p_rpc::{add_users, ask, holds, nodes, nodes_with, on, run, users};

/// The caller that signs, with an Ed25519 key of its own.
const PEER: u64 = ED25519_IDENTITY_BASE + 1;
const OTHER: u64 = ED25519_IDENTITY_BASE + 2;
const READ: &str = "query { Users { name } }";
pub(super) const SIGNATURES: &str = "query { _commits { fieldName signature { type identity } } }";

fn sign(identity: Option<u64>, write: SignedWrite, expected: Value) -> SignOnPeer {
    SignOnPeer {
        target: "target".into(),
        collection: "Users".into(),
        write,
        expected_data: expected,
        common: on("caller", identity),
        ..Default::default()
    }
}

pub(super) fn create(identity: Option<u64>, name: &str, expected: Value) -> SignOnPeer {
    sign(
        identity,
        SignedWrite::Create(json!({ "name": name })),
        expected,
    )
}

fn refused(call: SignOnPeer, error: &str) -> Actions {
    SignOnPeer {
        expected_error: Some(error.into()),
        ..call
    }
    .into()
}

/// The block fields and signers the target holds.
pub(super) fn signed_by(seed: u64, fields: &[&str]) -> Value {
    let signer = json!({ "type": "EdDSA", "identity": signing_config(seed).public_key_hex });
    let commits: Vec<Value> = fields
        .iter()
        .map(|field| json!({ "fieldName": field, "signature": signer }))
        .collect();
    json!({ "_commits": commits })
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_peer_signs_a_create_an_update_and_a_delete_with_its_own_key() {
    let doc = || SignOnPeer {
        common: Common {
            capture: captures([("doc", "/docID")]),
            ..on("caller", Some(PEER))
        },
        ..create(
            Some(PEER),
            "Ada",
            json!({ "docID": m::same("doc"), "precomputedDocID": m::same("doc") }),
        )
    };
    run(vec![
        // The target signs the writes of its own clients, and not this one.
        nodes(true),
        vec![
            add_users(None),
            doc().into(),
            holds(None, READ, users(&["Ada"])),
            holds(None, SIGNATURES, signed_by(PEER, &["name", "_C"])),
            sign(
                Some(PEER),
                SignedWrite::Update {
                    doc_id: Text::reference("doc"),
                    fields: json!({ "name": "Grace" }),
                },
                json!({ "update_Users": [{ "_docID": m::r("doc") }] }),
            )
            .into(),
            holds(None, READ, users(&["Grace"])),
            sign(
                Some(PEER),
                SignedWrite::Delete {
                    doc_id: Text::reference("doc"),
                },
                json!({ "delete_Users": [{ "_docID": m::r("doc") }] }),
            )
            .into(),
            holds(None, READ, users(&[])),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_key_that_is_not_the_callers_and_a_caller_without_a_token_sign_nothing() {
    run(vec![
        nodes(true),
        vec![
            add_users(None),
            refused(
                SignOnPeer {
                    key_seed: Some(OTHER),
                    ..create(Some(PEER), "Ada", Value::Null)
                },
                "the public key is not the caller's: client signing signs with the caller's own key",
            ),
            refused(
                SignOnPeer {
                    key_seed: Some(PEER),
                    ..create(None, "Ada", Value::Null)
                },
                "client signing requires an authenticated DID",
            ),
            holds(None, READ, users(&[])),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_signed_write_in_a_transaction_is_kept_when_the_peer_commits_it() {
    let in_txn = |call: CallPeer| CallPeer {
        txn: Some(0),
        ..call
    };
    run(vec![
        nodes(true),
        vec![
            add_users(None),
            ask(Some(PEER), PeerOperation::Begin).into(),
            SignOnPeer {
                txn: Some(0),
                ..create(
                    Some(PEER),
                    "Ada",
                    json!({ "docID": m::doc_id(), "precomputedDocID": m::doc_id() }),
                )
            }
            .into(),
            holds(None, READ, users(&[])),
            in_txn(ask(Some(PEER), PeerOperation::Commit)).into(),
            holds(None, READ, users(&["Ada"])),
            holds(None, SIGNATURES, signed_by(PEER, &["name", "_C"])),
        ],
    ]);
}

/// Every block of such a node is signed, and its own key signs none of a
/// peer's: the peer signs them.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_node_in_vera_mode_takes_the_write_a_peer_signs() {
    run(vec![
        vec![NewNode {
            is_document_acp_test: true,
            common: on("service", None),
            ..Default::default()
        }
        .into()],
        nodes_with(true, NewNode::default()),
        vec![
            add_users(None),
            create(
                Some(PEER),
                "Ada",
                json!({ "docID": m::doc_id(), "precomputedDocID": m::doc_id() }),
            )
            .into(),
            holds(None, READ, users(&["Ada"])),
            holds(None, SIGNATURES, signed_by(PEER, &["name", "_C"])),
        ],
    ]);
}
