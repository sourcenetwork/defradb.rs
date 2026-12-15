//! The instances `alloy/tiers.als` shows for its behaviours. Operation and
//! object names are the instance's. The collection's create is given here
//! (09-collection-identity), so the instance's root create is left out and
//! dropped from every parent list.

use crate::common::model::{context, Flags, NONE, VERSION_2};
use crate::common::{bump, check, create, evaluate, grant, revoke, tuple, view, Expect};

const CR_OWN: Flags = Flags {
    mg_wr: false,
    cr_own: true,
};

#[test]
fn t12_revoked_strong_creator_stands() {
    let ctx = context(NONE, NONE, &[("O1", "A0", "direct")]);
    let ops = [
        grant("G0", "A0", &[], tuple("O2", "Mg", "A2")),
        grant("G1", "A0", &[], tuple("O1", "SCr", "A1")),
        create("G2", "A1", &["G1"], "O2", "O1"),
        revoke("R0", "A0", &["G1"], tuple("O1", "SCr", "A1")),
        create("G4", "A1", &["G1"], "O0", "O1"),
    ];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["G1", "G2", "G4", "R0"],
            finals: &["G1", "G2", "G4", "R0"],
            refused: &["G0"],
            tuples: vec![],
        },
    );
}

#[test]
fn t13_weak_create_lost_to_bump() {
    let ctx = context(CR_OWN, CR_OWN, &[("O1", "A1", "direct")]);
    let ops = [
        grant("G1", "A1", &[], tuple("O1", "Cr", "A0")),
        bump("B0", "A1", &[], "O1", VERSION_2),
        create("G2", "A0", &["G1"], "O0", "O1"),
    ];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["B0", "G1"],
            finals: &["B0", "G1"],
            refused: &[],
            tuples: vec![tuple("O1", "Cr", "A0")],
        },
    );
}

#[test]
fn t14_final_owner_outside_bump() {
    let ctx = context(NONE, NONE, &[("O0", "A0", "direct")]);
    let ops = [
        grant("G0", "A0", &[], tuple("O1", "Mg", "A0")),
        grant("G1", "A0", &[], tuple("O0", "SCr", "A0")),
        grant("G2", "A0", &[], tuple("O0", "Mg", "A0")),
        create("G3", "A0", &["G1"], "O1", "O0"),
        grant("G5", "A0", &["G3"], tuple("O1", "SCr", "A0")),
        bump("B0", "A0", &[], "O0", VERSION_2),
    ];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["B0", "G1", "G2", "G3", "G5"],
            finals: &["B0", "G1", "G2", "G3", "G5"],
            refused: &["G0"],
            tuples: vec![
                tuple("O0", "SCr", "A0"),
                tuple("O0", "Mg", "A0"),
                tuple("O1", "SCr", "A0"),
            ],
        },
    );
}

#[test]
fn t15_bump_undoes_revocation() {
    let m1 = Flags {
        mg_wr: true,
        cr_own: true,
    };
    let ctx = context(m1, NONE, &[("O0", "A0", "direct")]);
    let ops = [
        grant("G2", "A0", &[], tuple("O0", "Cr", "A2")),
        create("G0", "A2", &["G2"], "O1", "O0"),
        grant("G1", "A2", &["G0"], tuple("O1", "Mg", "A1")),
        grant("G4", "A1", &["G1"], tuple("O1", "Wr", "A1")),
        revoke("R0", "A2", &["G1"], tuple("O1", "Mg", "A1")),
        bump("B0", "A0", &["G4"], "O0", VERSION_2),
    ];
    let peer = view(&ops, &ctx, &["G4", "R0"]);
    check(
        &peer,
        Expect {
            valid: &["G0", "G1", "G2", "R0"],
            finals: &["G2"],
            refused: &[],
            tuples: vec![tuple("O0", "Cr", "A2")],
        },
    );
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["B0", "G0", "G1", "G2", "G4"],
            finals: &["B0", "G2"],
            refused: &[],
            tuples: vec![
                tuple("O0", "Cr", "A2"),
                tuple("O1", "Mg", "A1"),
                tuple("O1", "Wr", "A1"),
            ],
        },
    );
}

#[test]
fn t16_old_edit_seen_by_bump_stands() {
    let m1 = Flags {
        mg_wr: true,
        cr_own: false,
    };
    let ctx = context(m1, NONE, &[("O0", "A1", "direct")]);
    let ops = [
        grant("G0", "A0", &[], tuple("O0", "Wr", "A1")),
        grant("G1", "A1", &[], tuple("O0", "Mg", "A0")),
        bump("B0", "A0", &[], "O0", VERSION_2),
        grant("G3", "A0", &["G1"], tuple("O0", "Wr", "A1")),
        bump("B1", "A1", &["G3"], "O0", VERSION_2),
    ];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["B1", "G1", "G3"],
            finals: &["B1", "G1"],
            refused: &["B0", "G0"],
            tuples: vec![tuple("O0", "Mg", "A0"), tuple("O0", "Wr", "A1")],
        },
    );
}
