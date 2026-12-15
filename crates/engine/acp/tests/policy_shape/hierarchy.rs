//! Constraint 1: management is a hierarchy, usersets and permissions included.

use super::{accepted, refusal, LIBRARY, NOTE};

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.hierarchy")]
fn the_designs_examples_are_hierarchies() {
    accepted(NOTE);
    accepted(LIBRARY);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.hierarchy")]
fn a_manager_that_accepts_what_it_manages_is_refused() {
    let error = refusal(
        r#"
name: groups
resources:
- name: group
  relations:
  - name: admin
    types: [actor, group->member]
    manages: [member]
  - name: member
    types: [actor]
  permissions:
  - name: read
  - name: update
  - name: delete
"#,
    );
    assert!(
        error.contains(
            "management is not a hierarchy: group.member is managed by group.admin, group.admin accepts group->member"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.hierarchy")]
fn nested_groups_are_a_hierarchy() {
    accepted(
        r#"
name: groups
resources:
- name: group
  relations:
  - name: admin
    types: [actor]
    manages: [member]
  - name: member
    types: [actor, group->member]
  permissions:
  - name: read
  - name: update
  - name: delete
"#,
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.hierarchy")]
fn a_manager_without_types_accepts_what_it_manages() {
    let error = refusal(
        r#"
name: open
resources:
- name: doc
  relations:
  - name: admin
    manages: [reader]
  - name: reader
    types: [actor]
  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
"#,
    );
    assert!(
        error.contains(
            "management is not a hierarchy: doc.reader is managed by doc.admin, doc.admin accepts doc->reader"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.hierarchy")]
fn a_relation_without_types_that_no_one_manages_is_accepted() {
    accepted(
        r#"
name: open
resources:
- name: doc
  relations:
  - name: admin
    types: [actor]
    manages: [reader]
  - name: reader
  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
"#,
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.hierarchy")]
fn a_userset_of_a_permission_reads_through_its_expression() {
    let error = refusal(
        r#"
name: through
resources:
- name: doc
  relations:
  - name: admin
    types: [actor, doc->can_edit]
    manages: [writer]
  - name: writer
    types: [actor]
  permissions:
  - name: can_edit
    expr: writer
  - name: read
  - name: update
  - name: delete
"#,
    );
    assert!(
        error.contains(
            "management is not a hierarchy: doc.writer is managed by doc.admin, doc.admin accepts doc->can_edit, doc.can_edit reads doc.writer"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.hierarchy")]
fn read_reads_update_and_finalize_in_the_graph() {
    let error = refusal(
        r#"
name: implied
resources:
- name: doc
  relations:
  - name: admin
    types: [actor, doc->read]
    manages: [writer]
  - name: writer
    types: [actor]
  - name: reader
    types: [actor]
  permissions:
  - name: read
    expr: reader
  - name: update
    expr: writer
  - name: delete
"#,
    );
    assert!(
        error.contains(
            "doc.writer is managed by doc.admin, doc.admin accepts doc->read, doc.read reads doc.update, doc.update reads doc.writer"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.hierarchy")]
fn an_arrow_reads_the_permission_on_every_resource_it_reaches() {
    let error = refusal(
        r#"
name: arrows
resources:
- name: folder
  relations:
  - name: viewer
    types: [actor]
  permissions:
  - name: view
    expr: viewer
  - name: read
  - name: update
  - name: delete
- name: file
  relations:
  - name: parent
    types: [folder]
  - name: admin
    types: [actor, file->see]
    manages: [parent]
  permissions:
  - name: see
    expr: parent->view
  - name: read
  - name: update
  - name: delete
"#,
    );
    assert!(
        error.contains(
            "file.parent is managed by file.admin, file.admin accepts file->see, file.see reads file.parent"
        ),
        "{error}"
    );
}
