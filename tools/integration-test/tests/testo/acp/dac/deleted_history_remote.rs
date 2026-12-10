//! On a remote-DAC (Vera) node a deleted private document's object is
//! archived, and an archived object stays closed: its retained history does
//! not become public once the archive reaches Vera (the scope of
//! `go.encryption.peer.acp`).

use integration_test::actions::{AddCollection, AddDACPolicy, AddDoc, DeleteDoc, NewNode, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const OWNER: u64 = 2;
const FOREIGN: u64 = 3;
/// How long the archive may take to reach the shared Vera node.
const ARCHIVE_SETTLES_MILLIS: u64 = 30_000;
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const POLICY: &str = r#"
name: test
description: a policy with a reader relation the owner manages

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

fn as_seed(seed: Option<u64>) -> Common {
    Common {
        node: Some("db0".into()),
        identity_seed: seed,
        ..Default::default()
    }
}

fn commits(seed: Option<u64>, expected: Value) -> Request {
    Request {
        request: Text::concat([
            Text::from(r#"query { _commits(docID: ""#),
            Text::reference("doc"),
            Text::from(r#"") { cid } }"#),
        ]),
        expected_data: json!({ "_commits": expected }),
        common: as_seed(seed),
        ..Default::default()
    }
}

fn users(seed: Option<u64>) -> Request {
    Request {
        request: Text::from("query { Users { name } }"),
        expected_data: json!({ "Users": [] }),
        common: as_seed(seed),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("go.encryption.peer.acp")]
fn a_deleted_private_documents_history_stays_hidden_on_a_remote_dac_node() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                is_document_acp_test: true,
                common: Common {
                    node: Some("service".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            NewNode {
                node_identity_seed: Some(0),
                with_identity: true,
                common: Common {
                    node: Some("db0".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    capture: captures([("policy", "/policyID")]),
                    ..as_seed(Some(OWNER))
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from(r#"type Users @policy(id: ""#),
                    Text::reference("policy"),
                    Text::from(r#"", resource: "users") { name: String }"#),
                ]),
                common: as_seed(Some(OWNER)),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "secret" })),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    retry: true,
                    ..as_seed(Some(OWNER))
                },
                ..Default::default()
            }
            .into(),
            commits(Some(FOREIGN), json!([])).into(),
            commits(None, json!([])).into(),
            users(Some(FOREIGN)).into(),
            DeleteDoc {
                collection: "Users".into(),
                doc_id: Text::reference("doc"),
                common: as_seed(Some(OWNER)),
                ..Default::default()
            }
            .into(),
            // The owner that deleted the document reads its history until the
            // archive settles, and nobody does once it has: an empty history
            // for the owner is the signal that the object is archived.
            Request {
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(ARCHIVE_SETTLES_MILLIS),
                        ..Default::default()
                    }),
                    ..as_seed(Some(OWNER))
                },
                ..commits(Some(OWNER), json!([]))
            }
            .into(),
            commits(Some(FOREIGN), json!([])).into(),
            commits(None, json!([])).into(),
            users(Some(FOREIGN)).into(),
        ],
        client_types: Some(CLIENTS),
        without_db: true,
        ..Default::default()
    }
    .execute();
}
