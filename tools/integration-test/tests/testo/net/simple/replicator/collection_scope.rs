//! A receiving node's collection-scoped registration survives a schema patch.

use integration_test::actions::{
    AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator, NewNode,
    PatchCollection, Request, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const POLICY: &str = r#"
description: A policy for the Users collection
name: test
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

fn as_owner_on(node: &str) -> Common {
    Common {
        identity_seed: Some(2),
        ..on(node)
    }
}

#[test]
#[mantra_macros::req_test("defra.net.replicator.collection_scope")]
fn a_registered_sender_delivers_a_protected_document_after_a_schema_patch() {
    let users = Text::concat([
        Text::from(r#"type Users @policy(id: ""#),
        Text::reference("policy"),
        Text::from(r#"", resource: "users") { name: String }"#),
    ]);
    let patch =
        r#"[{ "op": "add", "path": "/Users/Fields/-", "value": {"Name": "email", "Kind": 11} }]"#;
    let query = "query { Users { name email } }";

    TestCase {
        id: integration_test::scenario_id!(),
        // The harness does not run the SourceHub chain Go HTTP needs for document ACP.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        without_db: true,
        actions: vec![
            NewNode {
                is_document_acp_test: true,
                common: on("service"),
                ..Default::default()
            }
            .into(),
            NewNode {
                node_identity_seed: Some(0),
                network: true,
                with_identity: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                node_identity_seed: Some(1),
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
                    capture: captures([("policy", "/policyID")]),
                    ..as_owner_on("db0")
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: users.clone(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: users,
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
            // The receiver's registration confers the merge exception; the
            // sender's registration schedules delivery in the other direction.
            AddReplicator {
                target: "db0".into(),
                collections: vec!["Users".into()],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddReplicator {
                target: "db1".into(),
                collections: vec!["Users".into()],
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: patch.into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: patch.into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John", "email": "john@example.com" })),
                common: Common {
                    retry: true,
                    capture: captures([("doc", "/docID")]),
                    ..as_owner_on("db0")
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
            // db0 sends a protected document only to a node that may read it.
            AddDACActorRelationship {
                collection: "Users".into(),
                doc_id: Text::reference("doc"),
                relation: "reader".into(),
                target_identity_node: Some("db1".into()),
                expected_data: json!({ "existedAlready": false }),
                common: as_owner_on("db0"),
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
            Request {
                request: query.into(),
                expected_data: json!({ "Users": [{ "name": "John", "email": "john@example.com" }] }),
                common: as_owner_on("db1"),
                ..Default::default()
            }
            .into(),
            Request {
                request: query.into(),
                expected_data: json!({ "Users": [] }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
