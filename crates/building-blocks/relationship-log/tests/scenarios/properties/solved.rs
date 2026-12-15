//! One generated log, solved by brute force from the model's predicates and
//! by the library, with the two required to agree.

use std::collections::BTreeSet;

use relationship_log::{Evaluation, Evaluator, Log};

use super::generate::{generate, Generated, Limits};
use super::mapping::{library_context, library_ops, op_id};
use super::spec::{bit, has, subsets, Spec};
use crate::common::T;

pub struct Solved<'m> {
    pub spec: Spec<'m>,
    pub finals: u64,
    pub intake: Vec<u64>,
    pub admitted: u64,
    pub valid: u64,
    /// Peer views: each operation's own causal past, and unions of two.
    pub views: Vec<(u64, u64)>,
}

pub fn mask(ids: &BTreeSet<String>) -> u64 {
    ids.iter()
        .map(|id| bit(id[1..].parse::<usize>().expect("an op ID")))
        .fold(0, |set, b| set | b)
}

fn only<I>(what: &str, candidates: I) -> u64
where
    I: Iterator<Item = u64>,
{
    let found: Vec<u64> = candidates.collect();
    assert_eq!(found.len(), 1, "{what}: {} answers, {found:?}", found.len());
    found[0]
}

pub fn case(seed: u64, limits: Limits) -> Generated {
    generate(seed, limits)
}

/// Solves the model, runs the library on the same log, and requires the
/// final set, every intake verdict, the whole log's valid set and each peer
/// view's valid set to be the single answer the model's predicates allow.
pub fn solve(generated: &Generated) -> Solved<'_> {
    let spec = Spec::new(&generated.model);
    let finals = only(
        "final sets",
        subsets(spec.all()).filter(|&f| spec.final_def(f)),
    );
    let mut intake = vec![0u64; spec.len()];
    for y in 0..spec.len() {
        let own = only(
            "intake answers",
            subsets(spec.closure(y)).filter(|&own| spec.intake_ok(finals, &intake, y, own)),
        );
        intake[y] = own;
    }
    let admitted = (0..spec.len())
        .filter(|&x| has(intake[x], x))
        .fold(0, |set, x| set | bit(x));
    let valid = only(
        "valid sets",
        subsets(spec.all()).filter(|&v| spec.fix(finals, admitted, spec.all(), v)),
    );

    let ops = library_ops(generated);
    let context = library_context(generated);
    let log = Log::new(ops.clone()).expect("log");
    let evaluator = Evaluator::new(&log, &context).expect("evaluator");
    let whole: Evaluation<T> = evaluator.whole().expect("whole");
    assert_eq!(mask(&whole.finals), finals, "final set");
    assert_eq!(
        spec.all() & !mask(&whole.refused),
        admitted,
        "intake verdicts"
    );
    assert_eq!(mask(&whole.valid), valid, "valid set");

    let mut shuffled = ops;
    shuffled.reverse();
    for op in &mut shuffled {
        op.parents.reverse();
    }
    let log2 = Log::new(shuffled).expect("log");
    let again = Evaluator::new(&log2, &context)
        .expect("evaluator")
        .whole()
        .expect("whole");
    assert_eq!(again, whole, "the evaluation depends on input order");

    let mut views = Vec::new();
    let mut heads: Vec<Vec<usize>> = (0..spec.len()).map(|y| vec![y]).collect();
    for a in 0..spec.len() {
        for b in a + 1..spec.len() {
            heads.push(vec![a, b]);
        }
    }
    for pair in heads {
        let members = pair.iter().fold(0, |set, &y| set | spec.closure(y));
        if views.iter().any(|(seen, _)| *seen == members) {
            continue;
        }
        let ids: Vec<String> = pair.iter().map(|&y| op_id(y)).collect();
        let pinned = mask(&evaluator.view(&ids).expect("view").valid);
        let expected = only(
            "valid sets of a view",
            subsets(members).filter(|&v| spec.fix(finals, admitted, members, v)),
        );
        assert_eq!(pinned, expected, "valid set of the view {members:#b}");
        views.push((members, pinned));
    }

    Solved {
        spec,
        finals,
        intake,
        admitted,
        valid,
        views,
    }
}
