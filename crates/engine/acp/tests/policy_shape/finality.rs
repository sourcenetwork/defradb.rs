//! Constraint 4: `finalize`, a permission a `create` arrow reads, and the
//! collection `create` are plain. Constraint 5: usersets stay in the policy.

use super::{accepted, refusal, LIBRARY, NOTE};

fn finalize(expr: &str) -> String {
    NOTE.replace("    expr: finalizer", &format!("    expr: {expr}"))
}

fn create(expr: &str) -> String {
    LIBRARY.replace(
        "    create: author->publish",
        &format!("    create: {expr}"),
    )
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.plain_finality")]
fn finalize_must_be_a_union_of_relations() {
    let cases = [
        ("finalizer - reader", "it uses difference"),
        ("finalizer & admin", "it uses intersection"),
        ("finalizer + read", "'read' is a permission, not a relation"),
    ];
    for (expr, why) in cases {
        let error = refusal(&finalize(expr));
        assert!(
            error.contains(&format!(
                "permission 'note.finalize' must be a union of relations of 'note': {why}"
            )),
            "{expr}: {error}"
        );
    }
    accepted(&finalize("finalizer + admin"));
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.plain_finality")]
fn finalize_does_not_look_through_another_object() {
    let policy = NOTE
        .replace(
            "  - name: finalizer\n    types: [actor]\n",
            "  - name: finalizer\n    types: [actor]\n  - name: folder\n    types: [group]\n",
        )
        .replace("    expr: finalizer", "    expr: folder->read");
    let error = refusal(&policy);
    assert!(
        error.contains(
            "permission 'note.finalize' must be a union of relations of 'note': it looks through another object with 'folder->read'"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.plain_finality")]
fn a_permission_an_arrow_reads_must_be_a_union_of_relations() {
    let policy = LIBRARY.replace("    expr: publisher\n", "    expr: publisher & editor\n");
    let error = refusal(&policy);
    assert!(
        error.contains(
            "permission 'author.publish' must be a union of relations of 'author': it uses intersection"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.plain_finality")]
fn create_is_relations_and_arrows_by_union_and_intersection() {
    accepted(&create("author->publish & creator"));
    accepted(&create("(author->publish + creator) & author->publish"));
    let prefix =
        "collection create of resource 'book' must be a union or intersection of relations and arrows: ";
    let cases = [
        ("author->publish - creator", "it uses difference".to_owned()),
        ("read", "'read' is a permission, not a relation".to_owned()),
        ("owner", "'owner' cannot be named".to_owned()),
        ("stranger", "'stranger' is not a relation of 'book'".to_owned()),
        (
            "writer->publish",
            "arrow 'writer->publish': 'writer' is not a relation of 'book'".to_owned(),
        ),
        (
            "creator->publish",
            "arrow 'creator->publish': relation 'book.creator' must accept exactly one resource, the linked document's"
                .to_owned(),
        ),
        (
            "author->publisher",
            "arrow 'author->publisher': 'publisher' is not a permission of 'author'".to_owned(),
        ),
    ];
    for (expr, why) in cases {
        let error = refusal(&create(expr));
        assert!(error.contains(&format!("{prefix}{why}")), "{expr}: {error}");
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.plain_finality")]
fn a_create_that_does_not_parse_is_refused() {
    let error = refusal(&create("author->publish->again"));
    assert!(
        error.contains("collection create of resource 'book' is not a valid expression: "),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.plain_finality")]
fn other_permissions_use_the_whole_language() {
    accepted(&NOTE.replace(
        "    expr: writer + admin",
        "    expr: (writer & admin) - reader",
    ));
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.plain_finality")]
fn an_open_create_is_accepted() {
    accepted(&create("\"*\""));
    accepted(&LIBRARY.replace("  collection:\n    create: author->publish\n", ""));
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.usersets_in_policy")]
fn a_userset_of_another_policy_is_refused() {
    let error = refusal(&NOTE.replace("[actor, group->member]", "[actor, team->member]"));
    assert!(
        error.contains("unknown subject type 'team->member'"),
        "{error}"
    );
}
