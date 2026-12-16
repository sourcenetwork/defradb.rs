//! A document's `delete` permission carries no expression but `owner`.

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
fn only_no_expression_or_owner_is_allowed() {
    for allowed in ["", "  ", "owner", " owner "] {
        assert!(delete_expression_allowed(allowed), "{allowed:?}");
    }
    for refused in [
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
fn a_delete_without_an_expression_or_with_owner_is_accepted() {
    accepted(NOTE);
    accepted(&deleted_by("owner"));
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
