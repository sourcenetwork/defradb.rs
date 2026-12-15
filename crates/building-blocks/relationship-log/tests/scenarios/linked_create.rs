//! The instances `alloy/linked_create.als` and `alloy/linked_create_and.als`
//! show for their behaviours, with the instance's names. The collection's
//! create is given here, so the instance's root creates are left out.
//!
//! The models admit a create through a link only by a grant on the linked
//! document. The library also admits the linked document's owner without one
//! (decision 3 of `11-decisions-after-stage-2.md`), final when the linked
//! document's create is. No instance here has the linked document's owner
//! create through it, so every valid set below is the model's.

use crate::common::model::{context, Flags, NONE, VERSION_2};
use crate::common::{bump, check, create, evaluate, grant, linked_create, revoke, tuple, Expect};

const CR_OWN: Flags = Flags {
    mg_wr: false,
    cr_own: true,
};

#[test]
fn lc10_book_through_author() {
    let ctx = context(
        NONE,
        NONE,
        &[("O0", "A1", "linked"), ("O2", "A1", "direct")],
    );
    let ops = [
        grant("G3", "A1", &[], tuple("O2", "SCr", "A0")),
        create("G1", "A0", &["G3"], "O3", "O2"),
        grant("G0", "A0", &["G1"], tuple("O3", "SCr", "A1")),
        linked_create("G4", "A1", &["G0"], "O1", "O0", &[("p1", "O3")]),
    ];
    let all = &["G0", "G1", "G3", "G4"];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: all,
            finals: all,
            refused: &[],
            tuples: vec![tuple("O2", "SCr", "A0"), tuple("O3", "SCr", "A1")],
        },
    );
}

#[test]
fn lc11_final_book_survives() {
    let ctx = context(NONE, NONE, &[("O2", "A0", "mixed")]);
    let ops = [
        grant("G0", "A0", &[], tuple("O2", "SCr", "A1")),
        create("G1", "A1", &["G0"], "O1", "O2"),
        grant("G3", "A1", &["G1"], tuple("O1", "SCr", "A0")),
        bump("B0", "A0", &["G3"], "O2", VERSION_2),
        revoke("R0", "A1", &["B0"], tuple("O1", "SCr", "A0")),
        linked_create("G4", "A0", &["G3"], "O0", "O2", &[("p1", "O1")]),
    ];
    let all = &["B0", "G0", "G1", "G3", "G4", "R0"];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: all,
            finals: all,
            refused: &[],
            tuples: vec![tuple("O2", "SCr", "A1")],
        },
    );
}

#[test]
fn lc12_book_lost_with_tentative_author() {
    let ctx = context(
        CR_OWN,
        NONE,
        &[("O0", "A1", "linked"), ("O3", "A2", "direct")],
    );
    let ops = [
        grant("G2", "A2", &[], tuple("O3", "Cr", "A1")),
        create("G5", "A1", &["G2"], "O2", "O3"),
        grant("G0", "A0", &["G5"], tuple("O3", "Mg", "A2")),
        grant("G3", "A1", &["G0"], tuple("O2", "SCr", "A0")),
        linked_create("G4", "A0", &["G3"], "O1", "O0", &[("p1", "O2")]),
        bump("B0", "A2", &[], "O3", VERSION_2),
    ];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["B0", "G2"],
            finals: &["B0", "G2"],
            refused: &["G0"],
            tuples: vec![tuple("O3", "Cr", "A1")],
        },
    );
}

/// G0 and G1 are the collection owner's grants on their collections. The
/// instance has no root create in their past, so the model refuses them;
/// here the collection's create is given and they are final.
#[test]
fn lc13_other_collections_bump_no_effect() {
    let ctx = context(
        CR_OWN,
        NONE,
        &[("O0", "A0", "direct"), ("O1", "A0", "direct")],
    );
    let ops = [
        grant("G0", "A0", &[], tuple("O1", "Wr", "A0")),
        grant("G1", "A0", &[], tuple("O0", "Wr", "A0")),
        grant("G2", "A0", &[], tuple("O0", "Cr", "A0")),
        bump("B0", "A0", &[], "O2", VERSION_2),
        create("G4", "A0", &["G2"], "O2", "O0"),
        bump("B1", "A0", &[], "O1", VERSION_2),
    ];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["B1", "G0", "G1", "G2", "G4"],
            finals: &["B1", "G0", "G1", "G2"],
            refused: &["B0"],
            tuples: vec![
                tuple("O0", "Cr", "A0"),
                tuple("O0", "Wr", "A0"),
                tuple("O1", "Wr", "A0"),
            ],
        },
    );
}

#[test]
fn la8_book_through_two_is_final() {
    let ctx = context(NONE, NONE, &[("O3", "A1", "mixed2")]);
    let ops = [
        grant("G1", "A1", &[], tuple("O3", "SCr", "A1")),
        create("G3", "A1", &["G1"], "O2", "O3"),
        create("G4", "A1", &["G3"], "O1", "O3"),
        grant("G2", "A1", &["G4"], tuple("O2", "SCr", "A0")),
        grant("G5", "A1", &["G2"], tuple("O1", "SCr", "A0")),
        revoke("R0", "A1", &["G5"], tuple("O1", "SCr", "A0")),
        linked_create(
            "G6",
            "A0",
            &["G5"],
            "O0",
            "O3",
            &[("p1", "O1"), ("p2", "O2")],
        ),
    ];
    let all = &["G1", "G2", "G3", "G4", "G5", "G6", "R0"];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: all,
            finals: all,
            refused: &[],
            tuples: vec![tuple("O3", "SCr", "A1"), tuple("O2", "SCr", "A0")],
        },
    );
}

#[test]
fn la9_mixed_links_are_tentative() {
    let ctx = context(CR_OWN, NONE, &[("O2", "A0", "mixed2")]);
    let ops = [
        grant("G2", "A0", &[], tuple("O2", "SCr", "A0")),
        grant("G1", "A0", &[], tuple("O2", "Cr", "A1")),
        create("G5", "A0", &["G2"], "O1", "O2"),
        create("G6", "A1", &["G1"], "O3", "O2"),
        grant("G4", "A0", &["G5"], tuple("O1", "SCr", "A2")),
        revoke("R0", "A0", &["G4"], tuple("O1", "SCr", "A2")),
        grant("G0", "A1", &["G6"], tuple("O3", "SCr", "A2")),
        linked_create(
            "G7",
            "A2",
            &["G0", "G4"],
            "O0",
            "O2",
            &[("p1", "O1"), ("p2", "O3")],
        ),
    ];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["G0", "G1", "G2", "G4", "G5", "G6", "R0"],
            finals: &["G1", "G2", "G4", "G5", "R0"],
            refused: &[],
            tuples: vec![
                tuple("O2", "SCr", "A0"),
                tuple("O2", "Cr", "A1"),
                tuple("O3", "SCr", "A2"),
            ],
        },
    );
}
