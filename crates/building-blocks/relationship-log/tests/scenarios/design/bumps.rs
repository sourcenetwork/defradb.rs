//! Bumps: only the collection owner's count, a version not in force has no
//! effect, and a bump to a revision behind the one in force withdraws nothing.

use super::policy::{context_with, standard, DOCS, OWNER};
use crate::common::{bump, check, evaluate, grant, tuple, Expect};

#[test]
fn a_bump_to_a_version_not_in_force_has_no_effect() {
    let ctx = context_with(vec![standard(), standard()], &[("v2", 1)]);
    let ops = [
        grant("A1", OWNER, &[], tuple(DOCS, "admin", "m")),
        grant("W", "m", &["A1"], tuple(DOCS, "writer", "w")),
        bump("B", OWNER, &["A1"], DOCS, "void"),
    ];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["A1", "B", "W"],
            finals: &["A1", "B"],
            refused: &[],
            tuples: vec![tuple(DOCS, "admin", "m"), tuple(DOCS, "writer", "w")],
        },
    );
}

#[test]
fn a_bump_behind_the_revision_in_force_withdraws_nothing() {
    let ctx = context_with(
        vec![standard(), standard(), standard()],
        &[("v1", 1), ("v2", 2)],
    );
    let ops = [
        grant("A1", OWNER, &[], tuple(DOCS, "admin", "m")),
        bump("B2", OWNER, &["A1"], DOCS, "v2"),
        grant("X", "m", &["B2"], tuple(DOCS, "writer", "x")),
        grant("Y", "m", &["A1"], tuple(DOCS, "writer", "y")),
        bump("B1", OWNER, &["B2"], DOCS, "v1"),
    ];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["A1", "B1", "B2", "X"],
            finals: &["A1", "B1", "B2"],
            refused: &[],
            tuples: vec![tuple(DOCS, "admin", "m"), tuple(DOCS, "writer", "x")],
        },
    );
}

#[test]
fn only_the_collection_owner_bumps() {
    let ctx = context_with(vec![standard(), standard()], &[("v2", 1)]);
    let ops = [
        grant("A1", OWNER, &[], tuple(DOCS, "admin", "m")),
        grant("W", "m", &["A1"], tuple(DOCS, "writer", "w")),
        bump("B", "m", &["A1"], DOCS, "v2"),
    ];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["A1", "W"],
            finals: &["A1"],
            refused: &["B"],
            tuples: vec![tuple(DOCS, "admin", "m"), tuple(DOCS, "writer", "w")],
        },
    );
}
