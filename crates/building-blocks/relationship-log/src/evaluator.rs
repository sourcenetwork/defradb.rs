use std::collections::{BTreeMap, BTreeSet};

use crate::bitset::BitSet;
use crate::creates::any_create;
use crate::facts::{Derived, Facts};
use crate::finality::{finality, Finality};
use crate::view::View;
use crate::{Action, Context, Domain, Error, Evaluation, Log, Result, Tuple};

/// What is decided once per log and context: the facts and tier 1.
pub(crate) struct Judged<'a, D>
where
    D: Domain,
{
    pub(crate) facts: Facts<'a, D>,
    pub(crate) finality: &'a Finality,
}

/// What an evaluator decides from its log and context before any view is
/// judged: the derived facts, tier 1, and intake for every operation.
#[derive(Clone, Debug)]
pub(crate) struct Core<D>
where
    D: Domain,
{
    pub(crate) derived: Derived<D>,
    pub(crate) finality: Finality,
    pub(crate) intake: Vec<Option<bool>>,
}

impl<D> Core<D>
where
    D: Domain,
{
    pub(crate) fn new(log: &Log<D>, context: &Context<D>) -> Result<Self> {
        let derived = Derived::new(log, context);
        let finality = finality(&Facts::new(log, context, &derived))?;
        let mut core = Self {
            derived,
            finality,
            intake: vec![None; log.len()],
        };
        for &at in log.topological() {
            core.intake[at] = Some(core.judge_intake(log, context, at)?);
        }
        Ok(core)
    }

    pub(crate) fn judged<'a>(&'a self, log: &'a Log<D>, context: &'a Context<D>) -> Judged<'a, D> {
        Judged {
            facts: Facts::new(log, context, &self.derived),
            finality: &self.finality,
        }
    }

    /// Whether the operation at `at` is authorized in its own causal past,
    /// every operation in that past judged.
    pub(crate) fn judge_intake(
        &self,
        log: &Log<D>,
        context: &Context<D>,
        at: usize,
    ) -> Result<bool> {
        let judged = self.judged(log, context);
        let own = log.closure(at);
        View::new(&judged, &self.intake, &own).judge(at)
    }
}

enum CoreRef<'a, D>
where
    D: Domain,
{
    Owned(Core<D>),
    Borrowed(&'a Core<D>),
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
    log: &'a Log<D>,
    context: &'a Context<D>,
    core: CoreRef<'a, D>,
}

impl<'a, D> Evaluator<'a, D>
where
    D: Domain,
{
    pub fn new(log: &'a Log<D>, context: &'a Context<D>) -> Result<Self> {
        Ok(Self {
            log,
            context,
            core: CoreRef::Owned(Core::new(log, context)?),
        })
    }

    pub(crate) fn borrowed(log: &'a Log<D>, context: &'a Context<D>, core: &'a Core<D>) -> Self {
        Self {
            log,
            context,
            core: CoreRef::Borrowed(core),
        }
    }

    pub(crate) fn core(&self) -> &Core<D> {
        match &self.core {
            CoreRef::Owned(core) => core,
            CoreRef::Borrowed(core) => core,
        }
    }

    pub(crate) fn judged(&self) -> Judged<'_, D> {
        self.core().judged(self.log, self.context)
    }

    pub(crate) fn log(&self) -> &'a Log<D> {
        self.log
    }

    pub(crate) fn intake(&self) -> &[Option<bool>] {
        &self.core().intake
    }

    /// The whole log.
    pub fn whole(&self) -> Result<Evaluation<D>> {
        self.evaluate(&self.all())
    }

    pub(crate) fn all(&self) -> BitSet {
        let mut all = BitSet::new(self.log.len());
        for at in 0..self.log.len() {
            all.insert(at);
        }
        all
    }

    /// The view `heads` pin: the heads and their causal past.
    pub fn view(&self, heads: &[D::OpId]) -> Result<Evaluation<D>> {
        self.evaluate(&self.members(heads)?)
    }

    /// The heads and their causal past, as positions.
    pub(crate) fn members(&self, heads: &[D::OpId]) -> Result<BitSet> {
        let mut members = BitSet::new(self.log.len());
        for head in heads {
            let at = self
                .log
                .position(head)
                .ok_or_else(|| Error::UnknownHead(format!("{head:?}")))?;
            members.insert(at);
            members.union_with(self.log.past(at));
        }
        Ok(members)
    }

    /// Whether the operation is final, if the log holds it.
    pub fn is_final(&self, id: &D::OpId) -> Option<bool> {
        let at = self.log.position(id)?;
        Some(self.core().finality.finals.contains(at))
    }

    /// Whether the operation is authorized in its own causal past, if the log
    /// holds it.
    pub fn admitted(&self, id: &D::OpId) -> Option<bool> {
        let at = self.log.position(id)?;
        self.core().intake[at]
    }

    /// The tuples a set of operations gives, taken as valid: every grant in
    /// it that no revocation in it cancels. A block's pinned view counting
    /// only what is valid in the whole log is such a set.
    pub fn tuples(&self, valid: &BTreeSet<D::OpId>) -> BTreeSet<Tuple<D>> {
        let mut members = BitSet::new(self.log.len());
        for at in valid.iter().filter_map(|id| self.log.position(id)) {
            members.insert(at);
        }
        self.tuples_of(&members)
    }

    /// The valid members of `members`.
    pub(crate) fn valid_in(&self, members: &BitSet) -> Result<BitSet> {
        let judged = self.judged();
        let mut view = View::new(&judged, self.intake(), members);
        let mut valid = BitSet::new(self.log.len());
        for at in members.iter() {
            if view.valid(at)? {
                valid.insert(at);
            }
        }
        Ok(valid)
    }

    pub(crate) fn evaluate(&self, members: &BitSet) -> Result<Evaluation<D>> {
        let valid = self.valid_in(members)?;
        self.evaluation_of(members, &valid)
    }

    /// What `valid` among `members` says.
    pub(crate) fn evaluation_of(&self, members: &BitSet, valid: &BitSet) -> Result<Evaluation<D>> {
        let log = self.log;
        let core = self.core();
        let mut evaluation = Evaluation {
            valid: BTreeSet::new(),
            finals: BTreeSet::new(),
            refused: BTreeSet::new(),
            tuples: self.tuples_of(valid),
            owners: BTreeMap::new(),
        };
        for at in members.iter() {
            let id = &log.op(at).id;
            if valid.contains(at) {
                evaluation.valid.insert(id.clone());
            }
            if core.finality.finals.contains(at) {
                evaluation.finals.insert(id.clone());
            }
            if core.intake[at] == Some(false) {
                evaluation.refused.insert(id.clone());
            }
        }
        for (id, collection) in self.context.collections() {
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

    /// Whether the grant at `grant` is cancelled by a revocation in
    /// `members` that had not seen it.
    pub(crate) fn cancelled(&self, members: &BitSet, grant: usize) -> bool {
        let Action::Grant(tuple) = &self.log.op(grant).action else {
            return false;
        };
        self.log
            .revokes_of(tuple)
            .iter()
            .any(|&revoke| members.contains(revoke) && !self.log.precedes(revoke, grant))
    }

    pub(crate) fn tuples_of(&self, members: &BitSet) -> BTreeSet<Tuple<D>> {
        let log = self.log;
        members
            .iter()
            .filter_map(|at| match &log.op(at).action {
                Action::Grant(tuple) => (!self.cancelled(members, at)).then(|| tuple.clone()),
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
