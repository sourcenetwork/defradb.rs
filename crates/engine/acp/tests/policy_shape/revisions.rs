//! Constraint 2: a revision is a hierarchy together with every earlier one,
//! and keeps the relations an earlier one trusted for finality owner-only.

use acp::policy_shape::{check_revision, Rejection};

use super::{parsed, text, LIBRARY, NOTE};

/// Revision 1 of "Why revisions are checked together": a group's admins are
/// a document's admins, and they manage the group's members.
const FIRST: &str = r#"
name: shared
resources:
- name: doc
  relations:
  - name: admin
    types: [actor]
  permissions:
  - name: read
  - name: update
  - name: delete
- name: group
  relations:
  - name: admin
    types: [actor, doc->admin]
    manages: [member]
  - name: member
    types: [actor]
  permissions:
  - name: read
  - name: update
  - name: delete
"#;

/// Revision 2 turns it around: a document's admins are a group's members.
const SECOND: &str = r#"
name: shared
resources:
- name: doc
  relations:
  - name: admin
    types: [actor, group->member]
  permissions:
  - name: read
  - name: update
  - name: delete
- name: group
  relations:
  - name: admin
    types: [actor]
    manages: [member]
  - name: member
    types: [actor]
  permissions:
  - name: read
  - name: update
  - name: delete
"#;

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.revisions")]
fn each_revision_alone_is_a_hierarchy() {
    check_revision(&[], &parsed(FIRST)).unwrap();
    check_revision(&[], &parsed(SECOND)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.revisions")]
fn a_revision_that_reverses_a_dependency_is_refused() {
    let error = check_revision(&[&parsed(FIRST)], &parsed(SECOND)).unwrap_err();
    assert!(matches!(error.rejection(), Rejection::Revisions(_)));
    assert_eq!(
        text(error),
        "together with the earlier revisions of the policy: management is not a hierarchy: \
         group.member is managed by group.admin, group.admin accepts doc->admin, \
         doc.admin accepts group->member"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.revisions")]
fn a_revision_that_adds_relations_and_edges_is_accepted() {
    let grown = NOTE.replace(
        "  - name: finalizer\n",
        "  - name: commenter\n    types: [actor, group->member]\n  - name: finalizer\n",
    );
    let grown = grown.replace(
        "    manages: [writer, reader]",
        "    manages: [writer, reader, commenter]",
    );
    check_revision(&[&parsed(NOTE)], &parsed(&grown)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.revisions")]
fn a_revision_cannot_delegate_what_an_earlier_one_trusted_for_finality() {
    let delegated = LIBRARY
        .replace(
            "    manages: [contributor]",
            "    manages: [contributor, publisher]",
        )
        .replace("    create: author->publish", "    create: \"*\"");
    check_revision(&[], &parsed(&delegated)).unwrap();
    let error = check_revision(&[&parsed(LIBRARY)], &parsed(&delegated)).unwrap_err();
    assert_eq!(
        text(error),
        "together with the earlier revisions of the policy: authority relation 'author.publisher' \
         (read by author.publish, which the collection create of 'book' reads) must not be \
         managed by another relation, but 'author.editor' manages it"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.revisions")]
fn a_revision_that_breaks_a_rule_alone_is_refused_as_alone() {
    let broken = NOTE.replace("    expr: finalizer", "    expr: finalizer - reader");
    let error = check_revision(&[&parsed(NOTE)], &parsed(&broken)).unwrap_err();
    assert!(!matches!(error.rejection(), Rejection::Revisions(_)));
}
