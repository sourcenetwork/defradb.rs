//! A policy the permission engine can evaluate once `read`, `share` and
//! `decrypt` are joined.

use integration_test::test_case::TestCase;

use super::super::create_gate::common::{add_policy, Action};
use super::common::{refused, CLIENTS};

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

const NO_MODEL: &str = "the policy has no model the permission engine can evaluate, with read, share and decrypt joined as the closure joins them: ";

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.evaluable")]
fn a_relation_named_like_a_document_permission_is_refused() {
    run(vec![refused(
        r#"
name: named
resources:
- name: note
  relations:
  - name: share
    types:
    - actor
  permissions:
  - name: read
    expr: share
  - name: decrypt
  - name: finalize
  - name: update
  - name: delete
"#,
        "relation 'note.share' is named like a permission of every document: read, update, delete, finalize, share and decrypt are permissions, never relations",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.evaluable")]
fn an_exclusion_the_closure_closes_into_a_recursion_is_refused() {
    let policy = r#"
name: closed
resources:
- name: note
  relations:
  - name: parent
    types:
    - note
  - name: reader
    types:
    - actor
  permissions:
  - name: read
    expr: reader - parent->share
  - name: decrypt
  - name: finalize
  - name: update
  - name: delete
  - name: share
    expr: reader
"#;
    run(vec![
        refused(
            policy,
            &format!(
                "{NO_MODEL}non-stratified negation: `note.read` depends negatively on `note.share` within a cycle"
            ),
        ),
        add_policy(&policy.replace("parent->share", "parent->update"), "open"),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.evaluable")]
fn an_arrow_to_a_relation_of_the_linked_document_is_refused() {
    let policy = r#"
name: teams
resources:
- name: group
  relations:
  - name: member
    types:
    - actor
  permissions:
  - name: read
  - name: share
  - name: decrypt
  - name: finalize
  - name: update
  - name: delete
- name: note
  relations:
  - name: team
    types:
    - group
  permissions:
  - name: read
    expr: team->member
  - name: share
    expr: team->member
  - name: decrypt
    expr: team->member
  - name: finalize
  - name: update
  - name: delete
"#;
    run(vec![
        refused(
            policy,
            &format!("{NO_MODEL}duplicate relation `group.member`"),
        ),
        add_policy(&policy.replace("team->member", "team->owner"), "owners"),
    ]);
}
