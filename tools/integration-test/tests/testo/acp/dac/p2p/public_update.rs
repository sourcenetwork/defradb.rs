//! A document created without an identity under a policy is public, and an
//! unsigned update to it replicates between local-DAC nodes like any other.

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddReplicator, NewNode, Request, UpdateDoc,
    WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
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
  - expr: reader
    name: share
  - expr: reader
    name: decrypt
  - name: finalize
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

/// db0 replicates to db1; a document added and then updated on db0 without
/// an identity reaches db1 with its update.
fn replicate_public_update(mut actions: Vec<Actions>) -> Vec<Actions> {
    actions.extend([
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "before" })),
            common: Common {
                capture: captures([("doc", "/docID")]),
                retry: true,
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        synced("head0", "db0"),
        synced("head0", "db1"),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({ "name": "after" }),
            expected_data: json!({}),
            common: Common {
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
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

#[test]
#[mantra_macros::req_test("go.acp.dac.p2p.local-dac")]
fn an_unsigned_update_to_a_public_document_replicates_between_local_dac_nodes() {
    let mut actions = vec![node("db0", 0), node("db1", 1)];
    actions.push(policy("db0", "policy0"));
    actions.push(policy("db1", "policy1"));
    actions.extend(collection("db0", "policy0"));
    actions.extend(collection("db1", "policy1"));
    TestCase {
        id: integration_test::scenario_id!(),
        skip: Some("superseded by acp1.5: a document created without an identity under a policy is the node's own (defra.acp.relationship_collection.create), not public, and every block under a policy is signed"),
        without_db: true,
        ..TestCase::from_actions(replicate_public_update(actions))
    }
    .execute();
}
