//! A protected document goes only to a replicator whose node identity may read
//! it, and a grant delivers a previously withheld document.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator, NewNode,
    Request, Wait, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::identity::NODE_IDENTITY_BASE;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const OWNER: u64 = 1;
const RECEIVER: u64 = 1;
const AS_RECEIVER: u64 = NODE_IDENTITY_BASE + RECEIVER;

const POLICY: &str = r#"
name: protected replication
description: only the owner and readers may read a document
resources:
- name: users
  permissions:
  - name: read
    expr: reader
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

fn as_seed(node: &str, seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..on(node)
    }
}

fn collection(policy: &str) -> Text {
    Text::concat([
        Text::from(r#"type Users @policy(id: ""#),
        Text::reference(policy),
        Text::from(r#"", resource: "users") { name: String }"#),
    ])
}

#[test]
#[mantra_macros::req_test("defra.net.replicator.read_gate")]
fn a_protected_document_is_withheld_until_the_replicator_can_read_it() {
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
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy0", "/policyID")]),
                ..as_seed("db0", OWNER)
            },
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy1", "/policyID")]),
                ..as_seed("db1", OWNER)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: collection("policy0"),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: collection("policy1"),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Alice" })),
            common: Common {
                capture: captures([("doc", "/docID")]),
                retry: true,
                ..as_seed("db0", OWNER)
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Wait {
            millis: Some(750),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::from("query { Users { name } }"),
            expected_data: json!({ "Users": [] }),
            common: as_seed("db1", OWNER),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from("query { _commits(docID: \""),
                Text::reference("doc"),
                Text::from("\") { cid } }"),
            ]),
            expected_data: json!({ "_commits": m::length(0) }),
            common: as_seed("db1", OWNER),
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "reader".into(),
            target_identity_seed: Some(AS_RECEIVER),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db0", OWNER),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::from("query { Users { name } }"),
            expected_data: json!({ "Users": [{ "name": "Alice" }] }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(10_000),
                    interval_millis: Some(200),
                }),
                ..as_seed("db1", OWNER)
            },
            ..Default::default()
        }
        .into(),
    ];
    actions.push(
        Request {
            request: Text::from("query { Users { name } }"),
            expected_data: json!({ "Users": [{ "name": "Alice" }] }),
            common: as_seed("db0", OWNER),
            ..Default::default()
        }
        .into(),
    );

    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}
