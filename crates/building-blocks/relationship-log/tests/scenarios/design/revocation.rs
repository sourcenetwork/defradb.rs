//! Remove-wins, withdrawal by revocation, and the cascade, as
//! `03-relationship-collection.md` states them under Rules and "Behaviour to
//! expect".

use super::policy::{context, DOCS, OWNER};
use crate::common::{check, evaluate, grant, revoke, tuple, view, Expect};

#[test]
fn a_grant_concurrent_with_a_revocation_is_cancelled() {
    let ops = [
        grant("G1", OWNER, &[], tuple(DOCS, "writer", "w")),
        revoke("R1", OWNER, &["G1"], tuple(DOCS, "writer", "w")),
        grant("G2", OWNER, &["G1"], tuple(DOCS, "writer", "w")),
    ];
    let all = &["G1", "G2", "R1"];
    check(
        &evaluate(&ops, &context()),
        Expect {
            valid: all,
            finals: all,
            refused: &[],
            tuples: vec![],
        },
    );
    let mut again = ops.to_vec();
    again.push(grant(
        "G3",
        OWNER,
        &["R1", "G2"],
        tuple(DOCS, "writer", "w"),
    ));
    let evaluation = evaluate(&again, &context());
    assert_eq!(
        evaluation.tuples.into_iter().collect::<Vec<_>>(),
        vec![tuple(DOCS, "writer", "w")]
    );
}

#[test]
fn two_parallel_revoke_then_grant_sequences_cancel_each_other() {
    let ops = vec![
        grant("G1", OWNER, &[], tuple(DOCS, "writer", "w")),
        revoke("Ra", OWNER, &["G1"], tuple(DOCS, "writer", "w")),
        grant("Ga", OWNER, &["Ra"], tuple(DOCS, "writer", "w")),
        revoke("Rb", OWNER, &["G1"], tuple(DOCS, "writer", "w")),
        grant("Gb", OWNER, &["Rb"], tuple(DOCS, "writer", "w")),
    ];
    assert!(evaluate(&ops, &context()).tuples.is_empty());
    let mut more = ops;
    more.push(grant(
        "Gc",
        OWNER,
        &["Ga", "Gb"],
        tuple(DOCS, "writer", "w"),
    ));
    assert_eq!(evaluate(&more, &context()).tuples.len(), 1);
}

#[test]
fn a_revoked_manager_keeps_only_what_the_revocation_had_seen() {
    let ops = [
        grant("A1", OWNER, &[], tuple(DOCS, "admin", "m")),
        grant("W1", "m", &["A1"], tuple(DOCS, "writer", "w1")),
        revoke("R", OWNER, &["W1"], tuple(DOCS, "admin", "m")),
        grant("W2", "m", &["A1"], tuple(DOCS, "writer", "w2")),
        grant("W3", "m", &["R"], tuple(DOCS, "writer", "w3")),
    ];
    check(
        &evaluate(&ops, &context()),
        Expect {
            valid: &["A1", "R", "W1"],
            finals: &["A1", "R"],
            refused: &["W3"],
            tuples: vec![tuple(DOCS, "writer", "w1")],
        },
    );
}

/// A void operation counts again when the revocation that voided it is
/// voided from higher up, so learning of a revocation adds a tuple.
#[test]
fn a_void_operation_counts_again_when_its_revocation_is_voided() {
    let ops = [
        grant("B1", OWNER, &[], tuple(DOCS, "boss", "b")),
        grant("A1", "b", &["B1"], tuple(DOCS, "admin", "m")),
        grant("W", "m", &["A1"], tuple(DOCS, "writer", "w")),
        revoke("R", "b", &["A1"], tuple(DOCS, "admin", "m")),
        revoke("RB", OWNER, &["A1"], tuple(DOCS, "boss", "b")),
    ];
    let before = view(&ops, &context(), &["W", "R"]);
    assert!(!before.valid.contains("W"));
    assert!(!before.tuples.contains(&tuple(DOCS, "writer", "w")));
    check(
        &evaluate(&ops, &context()),
        Expect {
            valid: &["A1", "B1", "RB", "W"],
            finals: &["B1", "RB"],
            refused: &[],
            tuples: vec![tuple(DOCS, "admin", "m"), tuple(DOCS, "writer", "w")],
        },
    );
}

/// Voiding follows authority, not position in the DAG: what relied on a void
/// grant is void, and an operation that merely has it among its parents is
/// not.
#[test]
fn voiding_follows_authority_not_position() {
    let ops = [
        grant("B1", OWNER, &[], tuple(DOCS, "boss", "b")),
        revoke("RB", OWNER, &["B1"], tuple(DOCS, "boss", "b")),
        grant("A2", "b", &["B1"], tuple(DOCS, "admin", "m")),
        grant("W", "m", &["A2"], tuple(DOCS, "writer", "w")),
        grant("X", OWNER, &["W"], tuple(DOCS, "writer", "x")),
    ];
    check(
        &evaluate(&ops, &context()),
        Expect {
            valid: &["B1", "RB", "X"],
            finals: &["B1", "RB", "X"],
            refused: &[],
            tuples: vec![tuple(DOCS, "writer", "x")],
        },
    );
}

/// A revocation its own past does not authorize is refused at intake and
/// withdraws nothing: grown one operation at a time, the log takes it in
/// alone, without judging everything again, and judges as the same log
/// built at once.
#[test]
fn a_refused_revocation_is_taken_in_alone_and_withdraws_nothing() {
    use relationship_log::{Added, Log, LogState};
    let ops = [
        grant("G1", OWNER, &[], tuple(DOCS, "writer", "w")),
        revoke("X1", "stranger", &["G1"], tuple(DOCS, "writer", "w")),
    ];
    let mut grown = LogState::new(Log::new(vec![ops[0].clone()]).unwrap(), context()).unwrap();
    let added = grown.add(ops[1].clone(), None).unwrap();
    assert!(
        matches!(
            added,
            Added::One {
                admitted: false,
                valid: false,
                ..
            }
        ),
        "{added:?}"
    );
    let built = LogState::new(Log::new(ops.to_vec()).unwrap(), context()).unwrap();
    assert_eq!(built.evaluation().unwrap(), grown.evaluation().unwrap());
    assert!(grown.valid(&"G1".to_owned()));
    assert!(grown.refused(&"X1".to_owned()));
    let admitted = grown
        .add(
            revoke("R1", OWNER, &["G1"], tuple(DOCS, "writer", "w")),
            None,
        )
        .unwrap();
    assert_eq!(
        admitted,
        Added::Withdrew {
            changed: vec!["R1".to_owned()]
        },
        "the owner's revocation withdraws, and counts"
    );
}
