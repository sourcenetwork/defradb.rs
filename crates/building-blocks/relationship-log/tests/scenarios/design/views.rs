//! A pinned view is the same function on a causally closed subset, and a
//! malformed input is an error, not a verdict.

use std::collections::BTreeSet;

use relationship_log::{Collection, Context, Error, Evaluator, Log, Operation};

use super::policy::{context, standard, DOCS, OWNER};
use crate::common::{grant, revoke, tuple, T};

fn sample() -> Vec<Operation<T>> {
    vec![
        grant("B1", OWNER, &[], tuple(DOCS, "boss", "b")),
        grant("A1", "b", &["B1"], tuple(DOCS, "admin", "m")),
        grant("W", "m", &["A1"], tuple(DOCS, "writer", "w")),
        revoke("R", "b", &["A1"], tuple(DOCS, "admin", "m")),
        revoke("RB", OWNER, &["A1"], tuple(DOCS, "boss", "b")),
        grant("Z", "m", &["W", "R"], tuple(DOCS, "writer", "z")),
    ]
}

fn closure(ops: &[Operation<T>], head: &str) -> Vec<Operation<T>> {
    let mut wanted: BTreeSet<String> = BTreeSet::from([head.to_owned()]);
    loop {
        let more: BTreeSet<String> = ops
            .iter()
            .filter(|op| wanted.contains(&op.id))
            .flat_map(|op| op.parents.iter().cloned())
            .collect();
        if more.is_subset(&wanted) {
            break;
        }
        wanted.extend(more);
    }
    ops.iter()
        .filter(|op| wanted.contains(&op.id))
        .cloned()
        .collect()
}

#[test]
fn a_view_is_the_evaluation_of_its_operations_alone() {
    let ops = sample();
    let ctx = context();
    let log = Log::new(ops.clone()).expect("log");
    let evaluator = Evaluator::new(&log, &ctx).expect("evaluator");
    for op in &ops {
        let pinned = evaluator.view(std::slice::from_ref(&op.id)).expect("view");
        let alone = Log::new(closure(&ops, &op.id)).expect("log");
        let expected = Evaluator::new(&alone, &ctx)
            .expect("evaluator")
            .whole()
            .expect("whole");
        assert_eq!(pinned, expected, "view of {}", op.id);
    }
    let heads = ["RB".to_owned(), "Z".to_owned()];
    assert_eq!(evaluator.view(&heads), evaluator.whole());
}

#[test]
fn tuples_of_a_given_set_follow_remove_wins_within_it() {
    let ops = sample();
    let ctx = context();
    let log = Log::new(ops).expect("log");
    let evaluator = Evaluator::new(&log, &ctx).expect("evaluator");
    let set: BTreeSet<String> = ["A1", "R", "W"].iter().map(|s| (*s).to_owned()).collect();
    let expected: BTreeSet<_> = [tuple(DOCS, "writer", "w")].into_iter().collect();
    assert_eq!(evaluator.tuples(&set), expected);
}

#[test]
fn malformed_input_is_an_error() {
    let dup = vec![
        grant("X", OWNER, &[], tuple(DOCS, "boss", "b")),
        grant("X", OWNER, &[], tuple(DOCS, "boss", "c")),
    ];
    assert_eq!(
        Log::new(dup).err(),
        Some(Error::DuplicateOperation("\"X\"".to_owned()))
    );
    let missing = vec![grant("X", OWNER, &["Y"], tuple(DOCS, "boss", "b"))];
    assert!(matches!(
        Log::new(missing),
        Err(Error::MissingParent { .. })
    ));
    let cycle = vec![
        grant("X", OWNER, &["Y"], tuple(DOCS, "boss", "b")),
        grant("Y", OWNER, &["X"], tuple(DOCS, "boss", "c")),
    ];
    assert!(matches!(Log::new(cycle), Err(Error::Cycle(_))));
    let log = Log::new(sample()).expect("log");
    let ctx = context();
    let evaluator = Evaluator::new(&log, &ctx).expect("evaluator");
    assert!(matches!(
        evaluator.view(&["nope".to_owned()]),
        Err(Error::UnknownHead(_))
    ));
    let beyond = Context::<T>::new(vec![standard()]).with_collection(
        DOCS.to_owned(),
        Collection {
            owner: OWNER.to_owned(),
            resource: "doc".to_owned(),
            start: 3,
        },
    );
    assert!(matches!(beyond, Err(Error::UnknownRevision { .. })));
}
