//! The constraints a policy is checked against when it is added.

use integration_test::test_case::TestCase;

use super::super::create_gate::common::{add_policy, Action, LIBRARY};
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

const GROUPS: &str = r#"
name: groups
resources:
- name: group
  relations:
  - name: admin
    types:
    - actor
    - group->member
    manages:
    - member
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
"#;

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.hierarchy")]
fn a_manager_that_accepts_what_it_manages_is_refused() {
    run(vec![refused(
        GROUPS,
        "management is not a hierarchy: group.member is managed by group.admin, group.admin accepts group->member",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.hierarchy")]
fn nested_groups_and_the_designs_note_are_accepted() {
    let nested = GROUPS.replace(
        "    - actor\n    - group->member\n    manages:",
        "    - actor\n    manages:",
    );
    let nested = nested.replace(
        "  - name: member\n    types:\n    - actor\n",
        "  - name: member\n    types:\n    - actor\n    - group->member\n",
    );
    run(vec![
        add_policy(&nested, "groups"),
        add_policy(NOTE, "notes"),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.authority")]
fn a_managed_finalizer_is_refused() {
    run(vec![refused(
        &NOTE.replace("    - writer\n    - reader\n", "    - writer\n    - reader\n    - finalizer\n"),
        "authority relation 'note.finalizer' (read by note.finalize) must not be managed by another relation, but 'note.admin' manages it",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.authority")]
fn a_publisher_a_create_arrow_reads_must_take_only_actors() {
    run(vec![refused(
        &LIBRARY.replace(
            "  - name: publisher\n    types:\n    - actor\n",
            "  - name: publisher\n    types:\n    - actor\n    - author\n",
        ),
        "authority relation 'author.publisher' (read by author.publish, which the collection create of 'book' reads) must accept only actors and usersets of owner-only relations, but it accepts 'author'",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.plain_finality")]
fn finalize_with_difference_is_refused() {
    run(vec![refused(
        &NOTE.replace("    expr: finalizer", "    expr: finalizer - reader"),
        "permission 'note.finalize' must be a union of relations of 'note': it uses difference",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.plain_finality")]
fn create_with_difference_is_refused() {
    run(vec![refused(
        &LIBRARY.replace(
            "create: author->publish",
            "create: author->publish - editor",
        ),
        "collection create of resource 'book' must be a union or intersection of relations and arrows: it uses difference",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.plain_finality")]
fn create_through_an_arrow_to_a_missing_permission_is_refused() {
    run(vec![refused(
        &LIBRARY.replace("create: author->publish", "create: author->publisher"),
        "collection create of resource 'book' must be a union or intersection of relations and arrows: arrow 'author->publisher': 'publisher' is not a permission of 'author'",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.usersets_in_policy")]
fn a_userset_outside_the_policy_is_refused() {
    run(vec![refused(
        &NOTE.replace(
            "    - group->member\n  - name: reader",
            "    - team->member\n  - name: reader",
        ),
        "unknown subject type 'team->member'",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.typed_relations")]
fn a_relation_without_types_is_refused() {
    run(vec![refused(
        &GROUPS.replace(
            "  - name: member\n    types:\n    - actor\n",
            "  - name: member\n",
        ),
        "relation 'group.member' declares no types: every relation of a document policy must name the subjects it accepts (actor, a resource, or resource->relation)",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.permission_userset")]
fn a_userset_of_a_permission_is_refused() {
    run(vec![refused(
        &GROUPS.replace("    - group->member\n    manages:", "    - group->read\n    manages:"),
        "relation 'group.admin' accepts 'group->read', a userset of a permission, which the relationship log cannot follow",
    )]);
}
