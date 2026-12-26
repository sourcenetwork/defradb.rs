//! Policies, document relationships and node access control over P2P
//! (`defra.net.p2p_rpc`): each operation answers what the same node's HTTP API
//! answers to the same identity. The target runs in development mode and
//! serves HTTP beside P2P.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, CallPeer, Close, NewNode, PeerOperation, Start,
};
use integration_test::m;
use integration_test::scenario::identity::did;
use integration_test::scenario::{captures, Common, Text};
use serde_json::{json, Value};

use super::p2p_rpc::{add_users, ask, holds, nodes_with, on, run};

const AUTHOR: u64 = 2;
const READER: u64 = 3;
const OTHER: u64 = 4;
const READ: &str = "query { Users { name } }";
const POLICY: &str = r#"
name: test
description: a policy
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;

fn target() -> Vec<Actions> {
    nodes_with(
        true,
        NewNode {
            serve_http: true,
            ..Default::default()
        },
    )
}

/// The target with node access control on, the author its owner.
fn owned_target() -> Vec<Actions> {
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
            common: on("target", Some(AUTHOR)),
            ..Default::default()
        }
        .into(),
    ]);
    steps
}

/// An access control operation as `identity`; its strings may name captures.
fn access(identity: Option<u64>, operation: Value) -> CallPeer {
    ask(
        identity,
        PeerOperation::ApiJson(json!({ "Access": operation })),
    )
}

/// An operation P2P alone runs, because running it twice changes its answer.
fn changes(identity: u64, operation: Value, data: Value) -> Actions {
    CallPeer {
        expected_data: data,
        ..access(Some(identity), operation)
    }
    .into()
}

/// An operation both APIs answer with `data`.
fn answers(identity: u64, operation: Value, data: Value) -> Actions {
    CallPeer {
        expected_data: data,
        same_as_http: true,
        ..access(Some(identity), operation)
    }
    .into()
}

/// An operation both APIs refuse with a message holding `error`.
fn refuses(identity: Option<u64>, operation: Value, error: &str) -> Actions {
    CallPeer {
        expected_error: Some(error.into()),
        same_as_http: true,
        ..access(identity, operation)
    }
    .into()
}

/// The same step in the transaction that began `txn`th.
fn in_txn(txn: usize, step: Actions) -> Actions {
    match step {
        Actions::CallPeer(call) => CallPeer {
            txn: Some(txn),
            ..call
        }
        .into(),
        other => panic!("not a call to a peer: {other:?}"),
    }
}

fn users(names: &[&str]) -> Value {
    let users: Vec<Value> = names.iter().map(|name| json!({ "name": name })).collect();
    json!({ "Users": users })
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.access")]
fn a_policy_and_a_relationship_need_the_nodes_permission() {
    const DENIED: &str = "not authorized to perform operation";
    run(vec![
        owned_target(),
        guarded_document(),
        vec![
            refuses(Some(READER), json!("ListPolicies"), DENIED),
            refuses(
                Some(READER),
                json!({ "AddDocRelationship": on_ada("reader", &did(READER)) }),
                DENIED,
            ),
        ],
    ]);
}

/// The policy, added over P2P, the collection it guards and the author's
/// document in it.
fn guarded_document() -> Vec<Actions> {
    vec![
        CallPeer {
            expected_data: json!({ "PolicyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/PolicyID")]),
                ..on("caller", Some(AUTHOR))
            },
            ..access(Some(AUTHOR), json!({ "AddPolicy": { "policy": POLICY } }))
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: on("target", Some(AUTHOR)),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            common: Common {
                capture: captures([("ada", "/docID")]),
                ..on("target", Some(AUTHOR))
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// `actor` as `relation` of the author's document.
fn on_ada(relation: &str, actor: &str) -> Value {
    json!({
        "collection": "Users",
        "doc_id": { "$ref": "ada" },
        "relation": relation,
        "target_actor": actor,
    })
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.access")]
fn a_peer_reads_and_adds_policies_as_http_does() {
    let policy = json!({
        "id": m::r("policy"),
        "name": "test",
        "resources": m::nonempty(),
    });
    run(vec![
        target(),
        guarded_document(),
        vec![
            answers(READER, json!("ListPolicies"), json!([policy.clone()])),
            answers(
                READER,
                json!({ "GetPolicy": { "id": { "$ref": "policy" } } }),
                policy,
            ),
            refuses(
                Some(READER),
                json!({ "GetPolicy": { "id": "none" } }),
                "Policy 'none' not found",
            ),
            refuses(
                None,
                json!({ "AddPolicy": { "policy": POLICY } }),
                "creator",
            ),
            refuses(
                Some(AUTHOR),
                json!({ "AddPolicy": { "policy": "" } }),
                "policy data can not be empty",
            ),
            refuses(
                Some(AUTHOR),
                json!({ "AddPolicy": { "policy": POLICY, "nonce": "short" } }),
                "nonce",
            ),
            refuses(Some(AUTHOR), json!("DocumentAcpStatus"), "light client"),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.access")]
fn a_peer_shares_its_document_and_takes_it_back() {
    let reader = did(READER);
    let decide = |permission: &str| {
        json!({ "DecideDocAccess": {
            "actor": did(READER),
            "permission": permission,
            "policyID": { "$ref": "policy" },
            "resourceName": "users",
            "docID": { "$ref": "ada" },
        }})
    };
    let listing =
        json!({ "ListDocRelationships": { "collection": "Users", "doc_id": { "$ref": "ada" } } });
    run(vec![
        target(),
        guarded_document(),
        vec![
            holds(Some(READER), READ, users(&[])),
            answers(AUTHOR, decide("read"), json!({ "allowed": false })),
            changes(
                AUTHOR,
                json!({ "AddDocRelationship": on_ada("reader", &reader) }),
                json!({ "ExistedAlready": false }),
            ),
            holds(Some(READER), READ, users(&["Ada"])),
            answers(
                AUTHOR,
                json!({ "AddDocRelationship": on_ada("reader", &reader) }),
                json!({ "ExistedAlready": true }),
            ),
            answers(AUTHOR, decide("read"), json!({ "allowed": true })),
            answers(AUTHOR, decide("update"), json!({ "allowed": false })),
            answers(
                AUTHOR,
                json!({ "HasDocRelationship": on_ada("reader", &reader) }),
                json!(true),
            ),
            answers(AUTHOR, listing.clone(), m::length(2)),
            refuses(None, listing.clone(), "identity required for document ACP"),
            refuses(Some(READER), listing, "actor is not a manager of relation"),
            refuses(
                Some(READER),
                json!({ "AddDocRelationship": on_ada("reader", "*") }),
                "cannot create relationship: actor is not a manager of relation",
            ),
            refuses(
                Some(AUTHOR),
                decide("own"),
                "invalid document permission 'own'",
            ),
            // The whole batch is refused for its second entry.
            refuses(
                Some(AUTHOR),
                json!({ "AddDocRelationships": [on_ada("reader", &did(OTHER)), on_ada("owner", "*")] }),
                "cannot add owner relation",
            ),
            answers(
                AUTHOR,
                json!({ "HasDocRelationship": on_ada("reader", &did(OTHER)) }),
                json!(false),
            ),
            changes(
                AUTHOR,
                json!({ "AddDocRelationships": [
                    on_ada("reader", &reader),
                    on_ada("reader", "*"),
                ]}),
                json!([{ "ExistedAlready": true }, { "ExistedAlready": false }]),
            ),
            changes(
                AUTHOR,
                json!({ "DeleteDocRelationship": on_ada("reader", "*") }),
                json!({ "RecordFound": true }),
            ),
            changes(
                AUTHOR,
                json!({ "DeleteDocRelationship": on_ada("reader", &reader) }),
                json!({ "RecordFound": true }),
            ),
            answers(
                AUTHOR,
                json!({ "DeleteDocRelationship": on_ada("reader", &reader) }),
                json!({ "RecordFound": false }),
            ),
            holds(Some(READER), READ, users(&[])),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.access")]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions")]
fn a_shared_document_in_a_transaction_is_shared_once_it_commits() {
    let share = json!({ "AddDocRelationship": on_ada("reader", &did(READER)) });
    let own = |identity: u64, visible: bool, owner: bool| {
        answers(
            identity,
            json!({ "OwnDocuments": { "collection": "Users", "doc_ids": [{ "$ref": "ada" }] } }),
            json!({ "documents": [{
                "doc_id": m::r("ada"),
                "visible": visible,
                "is_owner": owner,
                "owner_registered": visible,
            }]}),
        )
    };
    run(vec![
        target(),
        guarded_document(),
        vec![
            refuses(
                Some(AUTHOR),
                json!({ "OwnDocuments": { "collection": "Users", "doc_ids": [] } }),
                "x-defradb-tx is required",
            ),
            ask(Some(AUTHOR), PeerOperation::Begin).into(),
            in_txn(0, own(AUTHOR, true, true)),
            in_txn(
                0,
                changes(AUTHOR, share.clone(), json!({ "ExistedAlready": false })),
            ),
            holds(Some(READER), READ, users(&[])),
            CallPeer {
                txn: Some(0),
                ..ask(Some(AUTHOR), PeerOperation::Discard)
            }
            .into(),
            holds(Some(READER), READ, users(&[])),
            ask(Some(AUTHOR), PeerOperation::Begin).into(),
            in_txn(
                1,
                changes(AUTHOR, share, json!({ "ExistedAlready": false })),
            ),
            CallPeer {
                txn: Some(1),
                ..ask(Some(AUTHOR), PeerOperation::Commit)
            }
            .into(),
            holds(Some(READER), READ, users(&["Ada"])),
            ask(Some(READER), PeerOperation::Begin).into(),
            in_txn(2, own(READER, true, false)),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.access")]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions")]
fn several_relationships_and_their_deletion_follow_their_transaction() {
    let end = |txn: usize, how: PeerOperation| -> Actions {
        CallPeer {
            txn: Some(txn),
            ..ask(Some(AUTHOR), how)
        }
        .into()
    };
    let begin = || -> Actions { ask(Some(AUTHOR), PeerOperation::Begin).into() };
    let share = |txn: usize| {
        in_txn(
            txn,
            changes(
                AUTHOR,
                json!({ "AddDocRelationships": [
                    on_ada("reader", &did(READER)),
                    on_ada("reader", &did(OTHER)),
                ]}),
                json!([{ "ExistedAlready": false }, { "ExistedAlready": false }]),
            ),
        )
    };
    let take_back = |txn: usize| {
        in_txn(
            txn,
            changes(
                AUTHOR,
                json!({ "DeleteDocRelationship": on_ada("reader", &did(READER)) }),
                json!({ "RecordFound": true }),
            ),
        )
    };
    let reads = |names: &[&str]| holds(Some(READER), READ, users(names));
    run(vec![
        target(),
        guarded_document(),
        vec![
            begin(),
            share(0),
            reads(&[]),
            end(0, PeerOperation::Discard),
            reads(&[]),
            begin(),
            share(1),
            end(1, PeerOperation::Commit),
            reads(&["Ada"]),
            holds(Some(OTHER), READ, users(&["Ada"])),
            begin(),
            take_back(2),
            reads(&["Ada"]),
            end(2, PeerOperation::Discard),
            reads(&["Ada"]),
            begin(),
            take_back(3),
            end(3, PeerOperation::Commit),
            reads(&[]),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.access")]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving.enable")]
fn nobody_takes_an_open_node_by_enabling_its_access_control() {
    run(vec![
        target(),
        vec![
            answers(
                READER,
                json!("NodeAcpStatus"),
                json!({ "Status": "not configured" }),
            ),
            refuses(
                Some(READER),
                json!({ "EnableNodeAcp": { "owner_did": did(READER) } }),
                "NAC (Node Access Control) is not enabled",
            ),
            answers(
                READER,
                json!("NodeAcpStatus"),
                json!({ "Status": "not configured" }),
            ),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
#[mantra_macros::req_test("defra.net.p2p_rpc.access")]
fn an_owner_runs_node_access_control_from_a_peer() {
    const DENIED: &str = "not authorized to perform operation. Permission: ";
    let status =
        |status: &str| answers(AUTHOR, json!("NodeAcpStatus"), json!({ "Status": status }));
    let admin = json!({ "Relation": "admin", "TargetActor": did(READER) });
    let enable = |owner: u64| json!({ "EnableNodeAcp": { "owner_did": did(owner) } });
    run(vec![
        owned_target(),
        vec![
            add_users(Some(AUTHOR)),
            refuses(
                None,
                enable(AUTHOR),
                "authentication required to enable NAC",
            ),
            refuses(
                Some(READER),
                enable(AUTHOR),
                "caller identity must match OwnerDID",
            ),
            // Already on: nothing changes, whoever asks.
            answers(AUTHOR, enable(AUTHOR), Value::Null),
            answers(READER, enable(READER), Value::Null),
            status("enabled"),
            refuses(
                Some(READER),
                json!("NodeAcpStatus"),
                &format!("{DENIED}get-nac-status"),
            ),
            refuses(
                Some(READER),
                json!("DisableNodeAcp"),
                &format!("{DENIED}disable-nac"),
            ),
            refuses(
                Some(READER),
                json!({ "AddNodeRelationship": admin }),
                &format!("{DENIED}add-nac-relation"),
            ),
            refuses(
                Some(AUTHOR),
                json!({ "AddNodeRelationships": [admin, { "Relation": "owner", "TargetActor": "*" }] }),
                "relation not in resource",
            ),
            changes(
                AUTHOR,
                json!({ "AddNodeRelationship": admin }),
                json!({ "ExistedAlready": false }),
            ),
            answers(
                AUTHOR,
                json!({ "AddNodeRelationships": [admin] }),
                json!([{ "ExistedAlready": true }]),
            ),
            answers(
                AUTHOR,
                json!({ "ExplainNodeAcp": { "subject": did(READER) } }),
                m::nonempty(),
            ),
            holds(Some(READER), READ, users(&[])),
            changes(
                AUTHOR,
                json!({ "DeleteNodeRelationship": admin }),
                json!({ "RecordFound": true }),
            ),
            answers(
                AUTHOR,
                json!({ "DeleteNodeRelationship": admin }),
                json!({ "RecordFound": false }),
            ),
            changes(AUTHOR, json!("DisableNodeAcp"), Value::Null),
            status("disabled temporarily"),
            refuses(Some(READER), enable(READER), "temporarily disabled"),
            refuses(
                Some(READER),
                json!("ReEnableNodeAcp"),
                &format!("{DENIED}re-enable-nac"),
            ),
            changes(AUTHOR, json!("ReEnableNodeAcp"), Value::Null),
            status("enabled"),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.access")]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions")]
fn a_grant_in_a_transaction_holds_once_it_commits() {
    const DENIED: &str = "not authorized to perform operation";
    let reader = json!({
        "Collection": "Users",
        "Relation": "reader",
        "TargetActor": did(READER),
    });
    let source = |parent: Option<&str>, kind: &str, subject: String| {
        json!({ "ChangeSourcePermission": {
            "permission": "list-index",
            "parent_source": parent,
            "subject_kind": kind,
            "subject": subject,
            "delete": false,
        }})
    };
    let team = source(None, "source", "team".into());
    let member = source(Some("team"), "actor", did(READER));
    let begin = || ask(Some(AUTHOR), PeerOperation::Begin).into();
    let end = |txn: usize, operation: PeerOperation| {
        CallPeer {
            txn: Some(txn),
            ..ask(Some(AUTHOR), operation)
        }
        .into()
    };
    let read = |data: Option<Value>| -> Actions {
        CallPeer {
            expected_error: data.is_none().then(|| DENIED.into()),
            expected_data: data.unwrap_or_default(),
            ..ask(Some(READER), PeerOperation::Request(READ.into()))
        }
        .into()
    };
    let indexes = || {
        ask(
            Some(READER),
            PeerOperation::ApiJson(json!({ "ListIndexes": { "collection": null } })),
        )
    };
    run(vec![
        owned_target(),
        vec![
            add_users(Some(AUTHOR)),
            read(None),
            refuses(Some(AUTHOR), team.clone(), "x-defradb-tx is required"),
            begin(),
            in_txn(
                0,
                changes(
                    AUTHOR,
                    json!({ "AddCollectionRelationship": reader }),
                    json!({ "ExistedAlready": false }),
                ),
            ),
            end(0, PeerOperation::Discard),
            read(None),
            begin(),
            in_txn(
                1,
                changes(
                    AUTHOR,
                    json!({ "AddCollectionRelationship": reader }),
                    json!({ "ExistedAlready": false }),
                ),
            ),
            in_txn(1, answers(AUTHOR, team.clone(), json!({ "changed": true }))),
            in_txn(1, changes(AUTHOR, member, json!({ "changed": true }))),
            end(1, PeerOperation::Commit),
            ask(Some(READER), PeerOperation::Begin).into(),
            in_txn(
                2,
                refuses(Some(READER), team, "requires an authorized actor"),
            ),
            read(Some(users(&[]))),
            CallPeer {
                expected_data: json!({}),
                ..indexes()
            }
            .into(),
            refuses(
                Some(READER),
                json!({ "AddCollectionRelationship": reader }),
                DENIED,
            ),
            begin(),
            in_txn(
                3,
                changes(
                    AUTHOR,
                    json!({ "DeleteCollectionRelationship": reader }),
                    json!({ "RecordFound": true }),
                ),
            ),
            end(3, PeerOperation::Discard),
            read(Some(users(&[]))),
            begin(),
            in_txn(
                4,
                changes(
                    AUTHOR,
                    json!({ "DeleteCollectionRelationship": reader }),
                    json!({ "RecordFound": true }),
                ),
            ),
            end(4, PeerOperation::Commit),
            read(None),
        ],
    ]);
}
