//! On Local ACP a receiving node registers a replicated genesis's signer as
//! owner only for a collection its host opted into genesis read access
//! (`defra.acp.local_incoming_genesis`). Elsewhere the replica stays
//! unregistered on the receiver, so it is public there, as in Go.

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddReplicator, DeleteDACActorRelationship,
    GenesisReadAccessSpec, NewNode, Request, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::identity::{node_did, NODE_IDENTITY_BASE};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const OWNER: u64 = 1;
const FOREIGN: u64 = 3;
/// The receiver's node identity, and the client seed acting as it.
const RECEIVER: u64 = 1;
const AS_RECEIVER: u64 = NODE_IDENTITY_BASE + RECEIVER;

const POLICY: &str = r#"
name: test
description: a policy with a reader relation the owner manages
resources:
- name: users
  permissions:
  - name: read
    expr: reader
  - name: share
    expr: reader
  - name: decrypt
    expr: reader
  - name: finalize
  - name: update
  - name: delete
  relations:
  - name: reader
    types:
    - actor
  - name: admin
    manages:
    - reader
    types:
    - actor
"#;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn as_seed(node: &str, seed: Option<u64>) -> Common {
    Common {
        identity_seed: seed,
        ..on(node)
    }
}

/// db0 signs, replicates to db1, and its owner adds one document `doc`
/// carrying `fields`; the case ends once db1 merged it. db1's host opts
/// `Users` in with `access`.
fn replicated(access: Option<Box<GenesisReadAccessSpec>>, fields: Value) -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![
        NewNode {
            node_identity_seed: Some(0),
            enable_signing: true,
            network: true,
            with_identity: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            node_identity_seed: Some(RECEIVER),
            network: true,
            with_identity: true,
            genesis_read_access: access,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ];
    for (node, policy) in [("db0", "policy0"), ("db1", "policy1")] {
        actions.extend([
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    capture: captures([(policy, "/policyID")]),
                    ..as_seed(node, Some(OWNER))
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from(r#"type Users @policy(id: ""#),
                    Text::reference(policy),
                    Text::from(
                        r#"", resource: "users") { name: String addressee: String @immutable }"#,
                    ),
                ]),
                common: on(node),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        ]);
    }
    actions.extend([
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(fields),
            common: Common {
                capture: captures([("doc", "/docID")]),
                retry: true,
                ..as_seed("db0", Some(OWNER))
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
    ]);
    actions
}

/// What `seed` (or an anonymous request) reads of `Users` on db1.
fn reads(seed: Option<u64>, users: Value) -> Actions {
    Request {
        request: Text::from("query { Users { name } }"),
        expected_data: json!({ "Users": users }),
        common: as_seed("db1", seed),
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        skip: Some("superseded by acp1.5: a node takes a replicated document's owner and readers from its policy's relationship log, which travels with the documents (defra.acp.exchange); genesis read access registers nothing there, and nothing under a policy is public"),
        // Only the in-process client signs the owner's write with the
        // owner's own key, so only there does the genesis name the owner.
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// On every Rust client: whoever signed the genesis, the receiver registers
/// no owner for a collection not opted in. Go has no `@immutable`.
fn run_on_rust_clients(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        skip: Some("superseded by acp1.5: a node takes a replicated document's owner and readers from its policy's relationship log, which travels with the documents (defra.acp.exchange); genesis read access registers nothing there, and nothing under a policy is public"),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_replica_of_a_collection_not_opted_in_is_public_on_the_receiver() {
    let mut actions = replicated(None, json!({ "name": "Alice" }));
    let alice = json!([{ "name": "Alice" }]);
    actions.extend([
        reads(None, alice.clone()),
        reads(Some(FOREIGN), alice.clone()),
        reads(Some(OWNER), alice),
        // Its history is public too: the create and the field commit.
        Request {
            request: Text::concat([
                "query { _commits(docID: \"".into(),
                Text::reference("doc"),
                "\") { cid } }".into(),
            ]),
            expected_data: json!({ "_commits": m::length(2) }),
            common: as_seed("db1", Some(FOREIGN)),
            ..Default::default()
        }
        .into(),
    ]);
    run_on_rust_clients(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn an_addressed_replica_is_read_only_by_its_owner_and_the_addressed_node() {
    let mut actions = replicated(
        Some(Box::new(GenesisReadAccessSpec {
            collection: "Users".into(),
            addressed_by: Some("addressee".into()),
        })),
        json!({ "name": "Alice", "addressee": node_did(RECEIVER) }),
    );
    let alice = json!([{ "name": "Alice" }]);
    actions.extend([
        reads(Some(OWNER), alice.clone()),
        reads(Some(AS_RECEIVER), alice),
        reads(Some(FOREIGN), json!([])),
        reads(None, json!([])),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A public opt-in: db1 registers the signer and everyone reads the replica.
fn public_replica(fields: Value) -> Vec<Actions> {
    let mut actions = replicated(
        Some(Box::new(GenesisReadAccessSpec {
            collection: "Users".into(),
            addressed_by: None,
        })),
        fields,
    );
    let alice = json!([{ "name": "Alice" }]);
    actions.extend([
        reads(Some(OWNER), alice.clone()),
        reads(Some(FOREIGN), alice.clone()),
        reads(None, alice),
        DeleteDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "reader".into(),
            target_actor: Some("*".into()),
            expected_data: json!({ "recordFound": true }),
            common: as_seed("db1", Some(OWNER)),
            ..Default::default()
        }
        .into(),
        reads(Some(FOREIGN), json!([])),
        reads(None, json!([])),
    ]);
    actions
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_public_replica_is_read_by_everyone() {
    run(
        integration_test::scenario_id!(),
        public_replica(json!({ "name": "Alice", "addressee": "anyone" })),
    );
}

/// A genesis that sets no `@immutable` field carries no Immutable block; the
/// public grant does not depend on one.
#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_public_replica_without_an_immutable_field_is_read_by_everyone() {
    run(
        integration_test::scenario_id!(),
        public_replica(json!({ "name": "Alice" })),
    );
}
