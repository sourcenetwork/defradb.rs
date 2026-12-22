//! A document signed by its owner replicates its updates between local-DAC
//! nodes. Between remote-DAC (Vera) nodes an anonymous document's signed
//! first block states that it has no owner, so the receiving node takes it
//! as public instead of waiting for a registration. A node in Vera mode
//! signs every block it writes and refuses a write that asks for none.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator, NewNode,
    Request, UpdateDoc, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const POLICY: &str = r#"
name: test
description: a policy with a reader relation the owner manages
resources:
- name: users
  permissions:
  - name: delete
  - expr: reader
    name: read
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

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str, seed: u64) -> Actions {
    NewNode {
        node_identity_seed: Some(seed),
        network: true,
        with_identity: true,
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn signing_node(name: &str, seed: u64) -> Actions {
    NewNode {
        node_identity_seed: Some(seed),
        enable_signing: true,
        network: true,
        with_identity: true,
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn policy(node: &str, capture: &str) -> Actions {
    AddDACPolicy {
        policy: POLICY.into(),
        expected_data: json!({ "policyID": m::nonempty_string() }),
        common: Common {
            identity_seed: Some(2),
            capture: captures([(capture, "/policyID")]),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

fn collection(node: &str, policy: &str) -> [Actions; 2] {
    [
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference(policy),
                Text::from(r#"", resource: "users") { name: String }"#),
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
    ]
}

/// On `db0`, the head the document's newest change made, captured as
/// `head`; on any other node, the wait until it merged that head.
fn synced(head: &str, node: &str) -> Actions {
    if node == "db0" {
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: Common {
                capture: captures([(head, "/cid")]),
                ..on(node)
            },
            ..Default::default()
        }
        .into()
    } else {
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference(head)),
            expected_data: json!({}),
            common: on(node),
            ..Default::default()
        }
        .into()
    }
}

/// db0 replicates to db1; a document added and then updated on db0 reaches
/// db1 with its update. `identity_seed` is `None` for an anonymous remote-DAC
/// document and the owner's seed for a local-DAC document.
fn replicate_update(mut actions: Vec<Actions>, identity_seed: Option<u64>) -> Vec<Actions> {
    actions.push(
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "before" })),
            common: Common {
                identity_seed,
                capture: captures([("doc", "/docID")]),
                retry: true,
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
    );
    if identity_seed.is_some() {
        actions.push(
            WaitForSync {
                doc_id: Some(Text::reference("doc")),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddDACActorRelationship {
                collection: "Users".into(),
                doc_id: Text::reference("doc"),
                relation: "reader".into(),
                target_identity_node: Some("db1".into()),
                expected_data: json!({ "existedAlready": false }),
                common: Common {
                    identity_seed,
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        synced("head0", "db0"),
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        synced("head0", "db1"),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({ "name": "after" }),
            expected_data: json!({}),
            common: Common {
                identity_seed,
                retry: true,
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        synced("head1", "db0"),
        synced("head1", "db1"),
        Request {
            request: Text::from("query { Users { name } }"),
            expected_data: json!({ "Users": [{ "name": "after" }] }),
            common: Common {
                identity_seed,
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

#[test]
#[mantra_macros::req_test("go.acp.dac.p2p.local-dac")]
fn a_signed_update_replicates_between_local_dac_nodes() {
    let mut actions = vec![signing_node("db0", 0), node("db1", 1)];
    actions.push(policy("db0", "policy0"));
    actions.push(policy("db1", "policy1"));
    actions.extend(collection("db0", "policy0"));
    actions.extend(collection("db1", "policy1"));
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        ..TestCase::from_actions(replicate_update(actions, Some(2)))
    }
    .execute();
}

fn remote_dac_nodes() -> Vec<Actions> {
    vec![
        NewNode {
            is_document_acp_test: true,
            common: on("service"),
            ..Default::default()
        }
        .into(),
        node("db0", 0),
        node("db1", 1),
    ]
}

/// Two nodes on one Vera deployment. A document added on db0 without an
/// identity is signed by db0 and states that it has no owner: db1 merges it
/// and its update without a registration, and an identity nobody granted
/// anything reads it there.
#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.no_owner")]
fn a_document_added_without_an_identity_is_public_on_a_remote_dac_peer_with_its_update() {
    let mut actions = remote_dac_nodes();
    actions.push(policy("db0", "policy"));
    for db in ["db0", "db1"] {
        actions.extend(collection(db, "policy"));
    }
    let mut actions = replicate_update(actions, None);
    actions.extend([
        Request {
            request: Text::from("query { Users { name } }"),
            expected_data: json!({ "Users": [{ "name": "after" }] }),
            common: Common {
                identity_seed: Some(3),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::from(
                r#"query { _commits(filter: {fieldName: {_eq: "_C"}}) { signature { identity } } }"#,
            ),
            expected_data: json!({
                "_commits": [
                    { "signature": { "identity": m::nonempty_string() } },
                    { "signature": { "identity": m::nonempty_string() } }
                ]
            }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A write that asks for no signature is refused on a node in Vera mode,
/// with a collection under a policy and with one under none, and nothing is
/// written.
#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.signing")]
fn a_remote_dac_node_refuses_a_write_that_asks_for_no_signature() {
    let mut actions = vec![
        NewNode {
            is_document_acp_test: true,
            common: on("service"),
            ..Default::default()
        }
        .into(),
        node("db0", 0),
    ];
    actions.push(policy("db0", "policy"));
    actions.extend(collection("db0", "policy"));
    actions.push(
        AddCollection {
            sdl: Text::from("type Notes { name: String }"),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    for collection in ["Users", "Notes"] {
        actions.extend([
            AddDoc {
                collection: collection.into(),
                doc_map: Some(json!({ "name": "unsigned" })),
                enable_signing: Some(false),
                expected_error: Some(
                    "enableSigning: false is refused: this node is in Vera mode and signs every \
                     block it writes; leave enableSigning out of the write"
                        .into(),
                ),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::from(format!("query {{ {collection} {{ name }} }}")),
                expected_data: json!({ collection: [] }),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        ]);
    }
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.signing")]
fn a_remote_dac_node_signs_a_document_added_without_an_identity() {
    let mut actions = vec![
        NewNode {
            is_document_acp_test: true,
            common: on("service"),
            ..Default::default()
        }
        .into(),
        node("db0", 0),
    ];
    actions.push(policy("db0", "policy"));
    actions.extend(collection("db0", "policy"));
    actions.extend([
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "signed" })),
            common: Common {
                retry: true,
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::from(
                r#"query { _commits(filter: {fieldName: {_eq: "_C"}}) { signature { identity } } }"#,
            ),
            expected_data: json!({
                "_commits": [{ "signature": { "identity": m::nonempty_string() } }]
            }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}
