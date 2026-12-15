//! Only the owner of a collection with a policy publishes a later version of
//! it, whether the caller signs or the node signs for it.

use integration_test::actions::{AddDACPolicy, PatchCollection};
use integration_test::m;
use integration_test::scenario::identity::did;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::super::policy_store::common::FIRST;
use super::common::{define, signing_node, Action};

const USERS: &str = r#"type Users @policy(id: "{p}", resource: "doc") { name: String }"#;

/// Identity `seed` adds a field to `Users`.
fn add_email(seed: u64, error: Option<String>) -> Action {
    PatchCollection {
        patch: Text::from(
            r#"[{ "op": "add", "path": "/Users/Fields/-", "value": {"Name": "email", "Kind": 11} }]"#,
        ),
        expected_error: error,
        common: Common {
            node: Some("db0".into()),
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.collection_identity.later_version")]
#[mantra_macros::req_test("defra.acp.policy_store.owner")]
fn only_the_owner_patches_a_collection_with_a_policy() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            signing_node("db0"),
            AddDACPolicy {
                policy: FIRST.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    node: Some("db0".into()),
                    identity_seed: Some(1),
                    capture: captures([("p", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            define("db0", Some(1), USERS, &["p"], None),
            add_email(
                2,
                Some(format!(
                    "only the owner of collection Users publishes its versions: the owner is {}, but this version is published by {}",
                    did(1),
                    did(2)
                )),
            ),
            add_email(1, None),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp]),
        ..Default::default()
    }
    .execute();
}
