//! Ownership from creates, strong and weak creates, `create` absent, and the
//! reading this library takes of two creates of one object.

use relationship_log::{Error, Log};

use super::policy::{context, DOCS, GROUPS, OWNER};
use crate::common::{check, create, evaluate, grant, revoke, tuple, view, Expect};

#[test]
fn create_absent_lets_anyone_create_finally() {
    let ops = [
        create("C", "x", &[], "G", GROUPS),
        grant("M", "x", &["C"], tuple("G", "member", "u")),
    ];
    let evaluation = evaluate(&ops, &context());
    check(
        &evaluation,
        Expect {
            valid: &["C", "M"],
            finals: &["C", "M"],
            refused: &[],
            tuples: vec![tuple("G", "member", "u")],
        },
    );
    assert_eq!(evaluation.owners.get("G").map(String::as_str), Some("x"));
}

#[test]
fn a_weak_creator_revoked_unseen_loses_the_document() {
    let ops = [
        grant("G1", OWNER, &[], tuple(DOCS, "weak", "u")),
        create("CE", "u", &["G1"], "E", DOCS),
        create("CD", "u", &["G1"], "D", DOCS),
        grant("X", "u", &["CD"], tuple("D", "writer", "w")),
        revoke("R", OWNER, &["G1", "CE"], tuple(DOCS, "weak", "u")),
    ];
    let evaluation = evaluate(&ops, &context());
    check(
        &evaluation,
        Expect {
            valid: &["CE", "G1", "R"],
            finals: &["G1", "R"],
            refused: &[],
            tuples: vec![],
        },
    );
    assert!(evaluation.owners.contains_key("E"));
    assert!(!evaluation.owners.contains_key("D"));
}

#[test]
fn a_create_naming_a_collection_or_an_undeclared_relation_is_refused() {
    let ops = [
        create("C", OWNER, &[], DOCS, GROUPS),
        grant("U", OWNER, &[], tuple(DOCS, "nobody", "u")),
        grant("N", OWNER, &[], tuple("unknown", "writer", "u")),
    ];
    check(
        &evaluate(&ops, &context()),
        Expect {
            valid: &[],
            finals: &[],
            refused: &["C", "N", "U"],
            tuples: vec![],
        },
    );
}

/// The open point "two creates for one object". One author signs a weak
/// create that a revocation voids and, later, a strong one: the document is
/// valid and final through the second, and an operation that saw only the
/// first stands or falls with it.
#[test]
fn two_creates_of_one_object_count_through_either() {
    let ops = [
        grant("G1", OWNER, &[], tuple(DOCS, "weak", "u")),
        create("C1", "u", &["G1"], "D", DOCS),
        revoke("R", OWNER, &["G1"], tuple(DOCS, "weak", "u")),
        grant("G2", OWNER, &["R"], tuple(DOCS, "creator", "u")),
        create("C2", "u", &["G2"], "D", DOCS),
        grant("X1", "u", &["C1"], tuple("D", "writer", "w1")),
        grant("X2", "u", &["C2"], tuple("D", "writer", "w2")),
    ];
    let evaluation = evaluate(&ops, &context());
    check(
        &evaluation,
        Expect {
            valid: &["C2", "G1", "G2", "R", "X2"],
            finals: &["C2", "G1", "G2", "R", "X2"],
            refused: &[],
            tuples: vec![tuple(DOCS, "creator", "u"), tuple("D", "writer", "w2")],
        },
    );
    assert_eq!(evaluation.owners.get("D").map(String::as_str), Some("u"));
    let peer = view(&ops, &context(), &["X1"]);
    assert!(peer.valid.contains("C1") && peer.valid.contains("X1"));
}

#[test]
fn creates_of_one_object_by_two_authors_are_refused_as_input() {
    let ops = [
        create("C1", "u", &[], "G", GROUPS),
        create("C2", "v", &[], "G", GROUPS),
    ];
    assert_eq!(
        Log::new(ops).err(),
        Some(Error::ConflictingCreates("\"G\"".to_owned()))
    );
}
