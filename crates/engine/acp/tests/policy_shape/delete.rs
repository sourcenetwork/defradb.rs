//! A document's `delete` permission carries no expression.

use acp::policy_shape::delete_expression_allowed;

use super::{accepted, refusal, NOTE};

fn deleted_by(expr: &str) -> String {
    NOTE.replacen(
        "  - name: delete\n  - name: finalize",
        &format!("  - name: delete\n    expr: {expr}\n  - name: finalize"),
        1,
    )
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.delete_owner_only")]
fn only_no_expression_is_allowed() {
    for allowed in ["", "  "] {
        assert!(delete_expression_allowed(allowed), "{allowed:?}");
    }
    for refused in [
        "owner",
        "writer",
        "owner + writer",
        "admin - writer",
        "author->publish",
    ] {
        assert!(!delete_expression_allowed(refused), "{refused:?}");
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.delete_owner_only")]
fn a_delete_without_an_expression_is_accepted() {
    accepted(NOTE);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.delete_owner_only")]
fn a_delete_of_owner_is_refused() {
    let error = refusal(&deleted_by("owner"));
    assert!(
        error.contains("the delete permission of resource 'note' must have no expression: only a document's owner deletes it (found \"owner\")"),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.delete_owner_only")]
fn a_delete_that_names_anyone_else_is_refused() {
    let error = refusal(&deleted_by("writer + admin"));
    assert!(
        error.contains("the delete permission of resource 'note' must have no expression: only a document's owner deletes it (found \"writer + admin\")"),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.delete_owner_only")]
fn a_resource_without_delete_passes_the_check() {
    accepted(&NOTE.replacen(
        "  - name: delete\n  - name: finalize",
        "  - name: finalize",
        1,
    ));
}
