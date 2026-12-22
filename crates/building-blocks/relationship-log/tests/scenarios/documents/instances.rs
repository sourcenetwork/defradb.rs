//! The instances `alloy/doc_tiers.als` shows for its behaviours (DT9 to
//! DT12). Names are the instance's: `Rel0`.. are written as the relation
//! each plays, users as `U0`, `U1`.

use relationship_log::{Outcome, Wait};

use super::policy::{context, Rules, CO, DO, VERSION_2};
use super::{block, judge, outcome, stored, COLLECTION, DOC};
use crate::common::{bump, create, grant, ids, revoke, tuple};

/// DT9, without a cut. Writer `U1` writes `Blk2`, then stamps it with
/// `Blk1` as a finalizer from a view that has not seen the owner revoke its
/// finalize (`R0`). The owner's `Blk0` has seen the revocation and does not
/// have `Blk1` beneath; `Blk1` counts all the same, and keeps vouching for
/// `Blk2`, which would be void without it: the collection owner's bump `B1`
/// moved the collection to a revision where nobody writes (`w2` is empty).
/// `U1`'s `Blk3`, pinning the revocation, is no stamp: `U1` writes there,
/// so it is stored, but it vouches for nothing, and is void after the bump.
#[test]
fn dt9_a_backdated_stamp_keeps_counting() {
    let first = Rules {
        manages: vec![("finalizer", "writer")],
        writers: vec!["writer"],
    };
    let second = Rules {
        manages: vec![("finalizer", "writer")],
        writers: vec![],
    };
    let ctx = context(&first, &second, false);
    let ops = [
        create("C0", DO, &[], DOC, COLLECTION),
        grant("G0", DO, &["C0"], tuple(DOC, "writer", "U1")),
        bump("B0", "U0", &["G0"], COLLECTION, VERSION_2),
        grant("G1", DO, &["B0"], tuple(DOC, "finalizer", "U1")),
        revoke("R0", DO, &["G1"], tuple(DOC, "finalizer", "U1")),
        bump("B1", CO, &[], COLLECTION, VERSION_2),
    ];
    let blk2 = block("Blk2", "U1", &[], &["B0"]);
    let blk1 = block("Blk1", "U1", &["Blk2"], &["G1"]);
    let blk0 = block("Blk0", DO, &[], &["C0", "R0"]);
    let blk3 = block("Blk3", "U1", &["Blk2"], &["R0"]);

    let earlier = judge(&ops, &ctx, &[blk1.clone(), blk2.clone()]);
    assert_eq!(outcome(&earlier, "Blk1"), &stored(true, true));
    assert_eq!(
        outcome(&earlier, "Blk2"),
        &stored(true, false),
        "vouched by Blk1"
    );

    let later = judge(&ops, &ctx, &[blk0, blk1, blk2, blk3]);
    assert_eq!(outcome(&later, "Blk0"), &stored(true, true));
    assert_eq!(
        outcome(&later, "Blk1"),
        &stored(true, true),
        "not cut by Blk0"
    );
    assert_eq!(outcome(&later, "Blk2"), &stored(true, false));
    assert_eq!(outcome(&later, "Blk3"), &stored(false, false), "no stamp");
    assert_eq!(
        later
            .valid()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        ids(&["Blk0", "Blk1", "Blk2"])
    );
}

/// DT10. A stamp made before a bump keeps vouching for a writer the second
/// revision rejects: the owner's `Blk0` pins a view without the bump, where
/// `U0` writes, and has `U0`'s `Blk1` beneath. Without the stamp `Blk1` is
/// void: in the whole log nobody but the owner writes.
#[test]
fn dt10_stamp_before_bump_vouches() {
    let first = Rules {
        manages: vec![],
        writers: vec!["writer"],
    };
    let ctx = context(&first, &Rules::default(), false);
    let ops = [
        create("C0", DO, &[], DOC, COLLECTION),
        grant("G0", DO, &["C0"], tuple(DOC, "writer", "U0")),
        bump("B0", CO, &[], COLLECTION, VERSION_2),
    ];
    let blk1 = block("Blk1", "U0", &[], &["G0"]);
    let blk0 = block("Blk0", DO, &["Blk1"], &["C0", "G0"]);

    let alone = judge(&ops, &ctx, std::slice::from_ref(&blk1));
    assert_eq!(outcome(&alone, "Blk1"), &stored(false, false));

    let stamped = judge(&ops, &ctx, &[blk0, blk1]);
    assert_eq!(outcome(&stamped, "Blk1"), &stored(true, false));
    assert_eq!(outcome(&stamped, "Blk0"), &stored(true, true));
}

/// DT11. A bump costs a block. Under the first revision editors manage
/// writers; `U0`, an editor by the owner's final grant `G1`, makes itself a
/// writer (`G0`) and writes `Blk0` pinning that grant. The bump `B0` had not
/// seen `G0`, so `G0` is void and so is `Blk0`, although `U0` writes in the
/// whole log as an editor (the second revision's writers) and nobody revoked
/// anything. A block written again on top of the bump counts.
#[test]
fn dt11_block_lost_to_bump() {
    let first = Rules {
        manages: vec![("editor", "writer"), ("finalizer", "editor")],
        writers: vec!["writer"],
    };
    let second = Rules {
        manages: vec![("finalizer", "editor")],
        writers: vec!["editor"],
    };
    let ctx = context(&first, &second, false);
    let ops = [
        create("C0", DO, &[], DOC, COLLECTION),
        grant("G1", DO, &["C0"], tuple(DOC, "editor", "U0")),
        grant("G0", "U0", &["G1"], tuple(DOC, "writer", "U0")),
        bump("B0", CO, &[], COLLECTION, VERSION_2),
    ];
    let blk0 = block("Blk0", "U0", &[], &["G0"]);
    let again = block("Again", "U0", &["Blk0"], &["G0", "B0"]);

    let judged = judge(&ops, &ctx, &[blk0, again]);
    assert_eq!(outcome(&judged, "Blk0"), &stored(false, false));
    assert_eq!(outcome(&judged, "Again"), &stored(true, false));
}

/// DT12. A weakly created document is lost whole. The owner's create `C0`
/// is admitted only by `weak_create`; the bump `B0` had not seen it, so it
/// is void, and with it every block, the owner's `Blk0` included, although
/// `Blk0` pins a view (`B3` had seen the create) where the create counts.
/// `B2` and `B4` are bumps by someone who does not own the collection.
#[test]
fn dt12_tentative_doc_lost_to_bump() {
    let ctx = context(&Rules::default(), &Rules::default(), true);
    let ops = [
        grant("Gw", CO, &[], tuple(COLLECTION, "weak", DO)),
        create("C0", DO, &["Gw"], DOC, COLLECTION),
        bump("B0", CO, &[], COLLECTION, VERSION_2),
        bump("B1", DO, &[], COLLECTION, VERSION_2),
        bump("B2", DO, &[], COLLECTION, VERSION_2),
        bump("B4", DO, &[], COLLECTION, VERSION_2),
        bump("B3", CO, &["C0", "B4"], COLLECTION, VERSION_2),
    ];
    let blk0 = block("Blk0", DO, &[], &["C0", "B2", "B3", "B4"]);
    let judged = judge(&ops, &ctx, &[blk0]);
    assert!(!judged.final_create);
    assert!(!judged.exists);
    assert_eq!(outcome(&judged, "Blk0"), &stored(false, false));
}

/// A block waits for an operation it pins that the log does not hold, and
/// for a parent it does not hold; one whose parent waits, waits too.
#[test]
fn a_block_waits_for_what_it_pins_and_its_parents() {
    let ctx = context(&Rules::default(), &Rules::default(), false);
    let ops = [create("C0", DO, &[], DOC, COLLECTION)];
    let judged = judge(
        &ops,
        &ctx,
        &[
            block("A", DO, &[], &["Missing"]),
            block("B", DO, &["A"], &["C0"]),
            block("C", DO, &["Gone"], &["C0"]),
        ],
    );
    assert_eq!(
        outcome(&judged, "A"),
        &Outcome::Waiting(Wait::Operation("Missing".to_owned()))
    );
    assert_eq!(
        outcome(&judged, "B"),
        &Outcome::Waiting(Wait::Block("A".to_owned()))
    );
    assert_eq!(
        outcome(&judged, "C"),
        &Outcome::Waiting(Wait::Block("Gone".to_owned()))
    );
}

/// A refused block is held for what builds on it, as a refused operation
/// is: the owner's block on a stranger's refused block is judged on its own
/// merits and counts, a stranger's block on it is refused in turn rather
/// than left waiting, and nothing vouches for the refused block.
#[test]
fn a_block_on_a_refused_block_is_judged_on_its_own_merits() {
    let ctx = context(&Rules::default(), &Rules::default(), false);
    let ops = [create("C0", DO, &[], DOC, COLLECTION)];
    let judged = judge(
        &ops,
        &ctx,
        &[
            block("Blk0", DO, &[], &["C0"]),
            block("Stranger", "U1", &["Blk0"], &["C0"]),
            block("Owner", DO, &["Stranger"], &["C0"]),
            block("Again", "U1", &["Stranger"], &["C0"]),
        ],
    );
    assert_eq!(
        outcome(&judged, "Stranger"),
        &Outcome::Refused(relationship_log::Refusal::NoStanding)
    );
    assert_eq!(outcome(&judged, "Owner"), &stored(true, true));
    assert_eq!(
        outcome(&judged, "Again"),
        &Outcome::Refused(relationship_log::Refusal::NoStanding)
    );
}

/// `holds_in_pin` gives the standing a block was admitted with: in DT9's
/// log, `U1` finalizes in the view `G1` pins and not in the one `R0` pins,
/// and writes in the view `B0` pins, whatever the whole log says.
#[test]
fn standing_in_a_pin_is_the_standing_judging_reads() {
    let first = Rules {
        manages: vec![("finalizer", "writer")],
        writers: vec!["writer"],
    };
    let second = Rules {
        manages: vec![("finalizer", "writer")],
        writers: vec![],
    };
    let ctx = context(&first, &second, false);
    let ops = [
        create("C0", DO, &[], DOC, COLLECTION),
        grant("G0", DO, &["C0"], tuple(DOC, "writer", "U1")),
        bump("B0", "U0", &["G0"], COLLECTION, VERSION_2),
        grant("G1", DO, &["B0"], tuple(DOC, "finalizer", "U1")),
        revoke("R0", DO, &["G1"], tuple(DOC, "finalizer", "U1")),
        bump("B1", CO, &[], COLLECTION, VERSION_2),
    ];
    let state = relationship_log::LogState::new(
        relationship_log::Log::new(ops.to_vec()).expect("log"),
        ctx,
    )
    .expect("state");
    let holds = |pin: &[&str], permission: &str| {
        let pin: Vec<String> = pin.iter().map(|op| (*op).to_owned()).collect();
        state
            .holds_in_pin(&pin, &DOC.to_owned(), &"U1".to_owned(), permission)
            .expect("standing")
    };
    assert!(holds(&["G1"], relationship_log::FINALIZE));
    assert!(!holds(&["R0"], relationship_log::FINALIZE));
    assert!(holds(&["B0"], relationship_log::WRITE));
    assert!(!state
        .holds_permission(
            &DOC.to_owned(),
            &"U1".to_owned(),
            relationship_log::FINALIZE
        )
        .expect("standing"));
}
