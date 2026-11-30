//! A bound collection with no documents can be deactivated, but reactivating
//! its old policy-less version is still refused.

use integration_test::actions::{
    AddCollection, AddDACPolicy, AddDoc, GetCollections, PatchCollection, Request,
    SetActiveCollectionVersion,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn binding_a_policy_survives_empty_collection_deactivation() {
    let actions = vec![
        AddDACPolicy {
            policy: r#"
name: empty-users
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
            sdl: r#"type EmptyUsers @governed(root: "empty-users-root") { name: String }"#.into(),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("EmptyUsers".into()),
            common: Common {
                capture: captures([("old", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: Text::concat([
                Text::from(r#"[{"op":"add","path":"/EmptyUsers/Policy","value":{"ID":""#),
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
        GetCollections {
            collection_name: Some("EmptyUsers".into()),
            common: Common {
                capture: captures([("bound", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op":"replace","path":"/EmptyUsers/IsActive","value":false}]"#.into(),
            common: Common {
                identity_seed: Some(1),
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
        SetActiveCollectionVersion {
            version_id: Text::reference("bound"),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "EmptyUsers".into(),
            doc_map: Some(json!({ "name": "Alice" })),
            common: Common {
                identity_seed: Some(1),
                retry: true,
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { EmptyUsers { _docID name } }".into(),
            expected_data: json!({ "EmptyUsers": [] }),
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
