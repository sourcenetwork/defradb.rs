use integration_test::actions::{
    AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, PivBearer, Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const CLIENTS: &[ClientType] = &[
    ClientType::InProcess,
    ClientType::RustHttp,
    ClientType::GoHttp,
];

const POLICY: &str = r#"
name: test
description: a policy whose owner reads the documents it creates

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

#[test]
#[mantra_macros::req_test("defra.identity.yubikey")]
fn a_keyring_signed_es256_token_reads_a_document_granted_to_its_did() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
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
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "secret" })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("secret", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            PivBearer {
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
            AddDACActorRelationship {
                collection: "Users".into(),
                doc_id: Text::reference("secret"),
                relation: "reader".into(),
                target_actor: Some(Text::from(PivBearer::did())),
                expected_data: json!({ "existedAlready": false }),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            PivBearer {
                expected_data: json!({ "Users": [{ "name": "secret" }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({ "Users": [] }),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
