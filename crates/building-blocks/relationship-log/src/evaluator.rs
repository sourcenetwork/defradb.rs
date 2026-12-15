use std::collections::{BTreeMap, BTreeSet};

use crate::bitset::BitSet;
use crate::creates::any_create;
use crate::facts::Facts;
use crate::finality::{finality, Finality};
use crate::view::View;
use crate::{Action, Context, Domain, Error, Evaluation, Log, Result, Tuple};

/// What is decided once per log and context: the facts and tier 1.
pub(crate) struct Judged<'a, D>
where
    D: Domain,
{
    pub(crate) facts: Facts<'a, D>,
    pub(crate) finality: Finality,
}

/// Evaluates views of one log under one context.
///
/// Building it decides finality and intake for every operation, each a
/// function of the operation's own causal past. A view is then judged on top
/// of those. A change of the revisions in force (a fork settled differently)
/// is a new context and a new evaluator.
pub struct Evaluator<'a, D>
where
    D: Domain,
{
    judged: Judged<'a, D>,
    intake: Vec<Option<bool>>,
}

impl<'a, D> Evaluator<'a, D>
where
    D: Domain,
{
    pub fn new(log: &'a Log<D>, context: &'a Context<D>) -> Result<Self> {
        let facts = Facts::new(log, context);
        let finality = finality(&facts)?;
        let mut evaluator = Self {
            judged: Judged { facts, finality },
            intake: vec![None; log.len()],
        };
        for &at in log.topological() {
            let mut own = log.past(at).clone();
            own.insert(at);
            let admitted = View::new(&evaluator.judged, &evaluator.intake, &own).judge(at)?;
            evaluator.intake[at] = Some(admitted);
        }
        Ok(evaluator)
    }

    /// The whole log.
    pub fn whole(&self) -> Result<Evaluation<D>> {
        let log = self.judged.facts.log;
        let mut all = BitSet::new(log.len());
        for at in 0..log.len() {
            all.insert(at);
        }
        self.evaluate(&all)
    }

    /// The view `heads` pin: the heads and their causal past.
    pub fn view(&self, heads: &[D::OpId]) -> Result<Evaluation<D>> {
        let log = self.judged.facts.log;
        let mut members = BitSet::new(log.len());
        for head in heads {
            let at = log
                .position(head)
                .ok_or_else(|| Error::UnknownHead(format!("{head:?}")))?;
            members.insert(at);
            members.union_with(log.past(at));
        }
        self.evaluate(&members)
    }

    /// Whether the operation is final, if the log holds it.
    pub fn is_final(&self, id: &D::OpId) -> Option<bool> {
        let at = self.judged.facts.log.position(id)?;
        Some(self.judged.finality.finals.contains(at))
    }

    /// Whether the operation is authorized in its own causal past, if the log
    /// holds it.
    pub fn admitted(&self, id: &D::OpId) -> Option<bool> {
        let at = self.judged.facts.log.position(id)?;
        self.intake[at]
    }

    /// The tuples a set of operations gives, taken as valid: every grant in
    /// it that no revocation in it cancels. A block's pinned view counting
    /// only what is valid in the whole log is such a set.
    pub fn tuples(&self, valid: &BTreeSet<D::OpId>) -> BTreeSet<Tuple<D>> {
        let log = self.judged.facts.log;
        let mut members = BitSet::new(log.len());
        for at in valid.iter().filter_map(|id| log.position(id)) {
            members.insert(at);
        }
        self.tuples_of(&members)
    }

    fn evaluate(&self, members: &BitSet) -> Result<Evaluation<D>> {
        let facts = &self.judged.facts;
        let log = facts.log;
        let mut view = View::new(&self.judged, &self.intake, members);
        let mut valid = BitSet::new(log.len());
        let mut evaluation = Evaluation {
            valid: BTreeSet::new(),
            finals: BTreeSet::new(),
            refused: BTreeSet::new(),
            tuples: BTreeSet::new(),
            owners: BTreeMap::new(),
        };
        for at in members.iter() {
            let id = &log.op(at).id;
            if view.valid(at)? {
                valid.insert(at);
                evaluation.valid.insert(id.clone());
            }
            if self.judged.finality.finals.contains(at) {
                evaluation.finals.insert(id.clone());
            }
            if self.intake[at] == Some(false) {
                evaluation.refused.insert(id.clone());
            }
        }
        evaluation.tuples = self.tuples_of(&valid);
        for (id, collection) in facts.context.collections() {
            evaluation
                .owners
                .insert(id.clone(), collection.owner.clone());
        }
        for at in valid.iter() {
            let op = log.op(at);
            if let Action::Create(create) = &op.action {
                let counts = any_create(log, &create.object, |c| Ok(valid.contains(c)))?;
                if counts {
                    evaluation
                        .owners
                        .insert(create.object.clone(), op.author.clone());
                }
            }
        }
        Ok(evaluation)
    }

    fn tuples_of(&self, members: &BitSet) -> BTreeSet<Tuple<D>> {
        let log = self.judged.facts.log;
        members
            .iter()
            .filter_map(|at| match &log.op(at).action {
                Action::Grant(tuple) => {
                    let cancelled = log
                        .revokes_of(tuple)
                        .iter()
                        .any(|&revoke| members.contains(revoke) && !log.precedes(revoke, at));
                    (!cancelled).then(|| tuple.clone())
                }
                _ => None,
            })
            .collect()
    }
}

/// The valid set, the final operations and the tuples of the whole log.
pub fn evaluate<D>(log: &Log<D>, context: &Context<D>) -> Result<Evaluation<D>>
where
    D: Domain,
{
    Evaluator::new(log, context)?.whole()
}
