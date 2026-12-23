//! A document's `delete` permission is its owner's alone.

use integration_test::actions::AddDACPolicy;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;

use super::super::create_gate::common::{add_policy, Action};
use super::common::{refused, CLIENTS, NOTE};

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

fn note_deleted_by(expr: &str) -> String {
    NOTE.replace(
        "  - name: delete\n  - name: finalize",
        &format!("  - name: delete\n    expr: {expr}\n  - name: finalize"),
    )
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.delete_owner_only")]
fn a_delete_granted_to_a_relation_is_refused() {
    run(vec![refused(
        &note_deleted_by("writer + admin"),
        "the delete permission of resource 'note' must have no expression: only a document's owner deletes it (found \"writer + admin\")",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.delete_owner_only")]
fn a_delete_with_no_expression_is_accepted() {
    run(vec![add_policy(NOTE, "bare")]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.delete_owner_only")]
fn a_delete_of_owner_is_refused() {
    run(vec![AddDACPolicy {
        policy: note_deleted_by("owner"),
        expected_error: Some("permission cannot reference `owner` relation".to_owned()),
        common: Common {
            identity_seed: Some(1),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()]);
}
