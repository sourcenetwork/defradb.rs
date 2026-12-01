//! A governed collection created without a policy can bind one later while
//! keeping its collection identity and retained documents.

use integration_test::actions::{
    AddCollection, AddDACPolicy, AddDoc, DeleteDoc, GetCollections, PatchCollection, Request,
    SetActiveCollectionVersion,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn binding_a_policy_keeps_existing_documents_and_protects_them() {
    let actions = vec![
        AddDACPolicy {
            policy: r#"
name: existing-users
resources:
- name: users
  permissions:
  - name: delete
  - name: read
  - name: update
"#
            .into(),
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
            sdl: r#"type Users @governed(root: "users-root") { name: String }"#.into(),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Users".into()),
            common: Common {
                capture: captures([("old", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Alice" })),
            common: Common {
                identity_seed: Some(2),
                retry: true,
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: Text::concat([
                Text::from(r#"[{"op":"add","path":"/Users/Policy","value":{"ID":""#),
                Text::reference("policy"),
                Text::from(r#"","ResourceName":"users"}}]"#),
            ]),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { _docID name } }".into(),
            expected_data: json!({ "Users": [{ "_docID": m::r("doc"), "name": "Alice" }] }),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { _docID name } }".into(),
            expected_data: json!({ "Users": [] }),
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("doc"),
                Text::from(r#"") { cid fieldName delta } }"#),
            ]),
            expected_data: json!({ "_commits": [] }),
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        DeleteDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("doc"),
                Text::from(r#"") { cid fieldName delta } }"#),
            ]),
            expected_data: json!({ "_commits": [] }),
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        SetActiveCollectionVersion {
            version_id: Text::reference("old"),
            expected_error: Some("collection policy cannot be mutated.".into()),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { _docID name } }".into(),
            expected_data: json!({ "Users": [] }),
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn binding_a_policy_protects_a_document_deleted_before_binding() {
    let actions = vec![
        AddDACPolicy {
            policy: r#"
name: deleted-users
resources:
- name: users
  permissions:
  - name: delete
  - name: read
  - name: update
"#
            .into(),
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
            sdl: r#"type DeletedUsers @governed(root: "deleted-users-root") { name: String }"#
                .into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "DeletedUsers".into(),
            doc_map: Some(json!({ "name": "Bob" })),
            common: Common {
                identity_seed: Some(2),
                retry: true,
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        DeleteDoc {
            collection: "DeletedUsers".into(),
            doc_id: Text::reference("doc"),
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: Text::concat([
                Text::from(r#"[{"op":"add","path":"/DeletedUsers/Policy","value":{"ID":""#),
                Text::reference("policy"),
                Text::from(r#"","ResourceName":"users"}}]"#),
            ]),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("doc"),
                Text::from(r#"") { cid fieldName delta } }"#),
            ]),
            expected_data: json!({ "_commits": [] }),
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("doc"),
                Text::from(r#"") { cid fieldName delta } }"#),
            ]),
            expected_data: json!({ "_commits": m::nonempty() }),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case.execute();
}
