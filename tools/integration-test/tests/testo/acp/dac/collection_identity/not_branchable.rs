//! A branchable collection cannot have a policy, and a policy is never
//! attached to a collection that has none.

use integration_test::actions::PatchCollection;
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;

use super::super::policy_store::common::{add, CLIENTS, FIRST};
use super::common::define;

#[test]
#[mantra_macros::req_test("defra.acp.collection_identity.not_branchable")]
fn a_branchable_collection_with_a_policy_is_refused() {
    let mut actions = add(FIRST, "p", 1);
    actions.push(define(
        "db",
        None,
        r#"type Users @branchable @policy(id: "{p}", resource: "doc") { name: String }"#,
        &["p"],
        Some("a branchable collection cannot have a policy for now. Collection: Users"),
    ));
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.collection_identity.policy_fixed")]
fn a_policy_is_not_attached_by_a_patch() {
    let mut actions = add(FIRST, "p", 1);
    actions.extend([
        define(
            "db",
            None,
            r#"type Users @governed(root: "users-root") { name: String }"#,
            &[],
            None,
        ),
        PatchCollection {
            patch: Text::concat([
                Text::from(r#"[{"op":"add","path":"/Users/Policy","value":{"ID":""#),
                Text::reference("p"),
                Text::from(r#"","ResourceName":"doc"}}]"#),
            ]),
            expected_error: Some("collection policy cannot be mutated.".into()),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
