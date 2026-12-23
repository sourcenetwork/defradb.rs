//! A log kept with its judgement, grown one operation at a time.
//!
//! An operation that withdraws nothing (a grant, or the first create of an
//! object no operation names yet) takes nothing from any operation already
//! held: an operation's validity reads grants and creates in its own causal
//! past, which a new operation is not in, and revocations and bumps
//! anywhere, which a grant or a create is not. So the valid set of the log with it is the valid set
//! before, with the new operation judged against it: its intake in its own
//! causal past, and its standing in the whole log with every other
//! operation's validity known. A revocation or a bump its own causal past
//! authorizes changes no operation's finality or intake, each a function of
//! the operation's own causal past, which it is not in: only the whole log's
//! valid set is judged again. A create that changes an object's binding
//! changes what earlier operations read of that object, so all of it is
//! judged again. A withdrawal its past refuses is never valid and withdraws
//! nothing.

use crate::bitset::BitSet;
use crate::evaluator::{Core, Evaluator};
use crate::finality::decide;
use crate::view::View;
use crate::{
    Action, Context, Document, DocumentJudgement, Domain, Evaluation, Log, Operation, Result, Tuple,
};

/// What adding one operation did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Added<D>
where
    D: Domain,
{
    /// The log was judged again from the start: anything may have changed.
    Again,
    /// A withdrawal its own causal past authorizes: the whole log's valid
    /// set was judged again, every other operation's intake and finality
    /// staying as they were. `changed` are the operations whose validity it
    /// changed, the withdrawal itself among them when it counts.
    Withdrew { changed: Vec<D::OpId> },
    /// Only the new operation was judged.
    One {
        /// Authorized in its own causal past.
        admitted: bool,
        valid: bool,
        is_final: bool,
        /// The tuple a valid grant gives, when no revocation cancels it.
        tuple: Option<Tuple<D>>,
        /// The object and owner a valid create gives.
        owner: Option<(D::Object, D::Actor)>,
    },
}

/// A log, its context, and the whole log's valid set.
#[derive(Clone, Debug)]
pub struct LogState<D>
where
    D: Domain,
{
    log: Log<D>,
    context: Context<D>,
    core: Core<D>,
    valid: BitSet,
}

impl<D> LogState<D>
where
    D: Domain,
{
    pub fn new(log: Log<D>, context: Context<D>) -> Result<Self> {
        let core = Core::new(&log, &context)?;
        let valid = Evaluator::borrowed(&log, &context, &core).valid_in(&all(log.len()))?;
        Ok(Self {
            log,
            context,
            core,
            valid,
        })
    }

    pub fn log(&self) -> &Log<D> {
        &self.log
    }

    pub fn context(&self) -> &Context<D> {
        &self.context
    }

    /// An evaluator of this log, sharing what the state already decided.
    pub fn evaluator(&self) -> Evaluator<'_, D> {
        Evaluator::borrowed(&self.log, &self.context, &self.core)
    }

    fn facts(&self) -> crate::facts::Facts<'_, D> {
        crate::facts::Facts::new(&self.log, &self.context, &self.core.derived)
    }

    /// The collection `object` is in: itself for a collection, the one its
    /// bound creates name for a document.
    pub fn home(&self, object: &D::Object) -> Option<D::Object> {
        self.facts().home(object).cloned()
    }

    /// The actor `object` is bound to: a collection's owner, or the creator
    /// of a document, whether or not its create counts.
    pub fn owner(&self, object: &D::Object) -> Option<D::Actor> {
        self.facts().owner(object).cloned()
    }

    /// The creates of `object` by `author`, in ID order: a document's first
    /// block pins them.
    pub fn creates_by(&self, object: &D::Object, author: &D::Actor) -> Vec<D::OpId> {
        let mut creates: Vec<D::OpId> = self
            .log
            .creates_of(object)
            .iter()
            .map(|&at| self.log.op(at))
            .filter(|op| &op.author == author)
            .map(|op| op.id.clone())
            .collect();
        creates.sort();
        creates
    }

    /// How many creates of `object` the log holds, by anyone.
    pub fn create_count(&self, object: &D::Object) -> usize {
        self.log.creates_of(object).len()
    }

    pub fn holds(&self, id: &D::OpId) -> bool {
        self.log.position(id).is_some()
    }

    /// Whether the operation counts in the whole log.
    pub fn valid(&self, id: &D::OpId) -> bool {
        self.log
            .position(id)
            .is_some_and(|at| self.valid.contains(at))
    }

    /// Whether the whole log gives `tuple`: a valid grant of it that no
    /// valid revocation it had not seen cancels.
    pub fn gives(&self, tuple: &Tuple<D>) -> bool {
        self.log
            .grants_on(&tuple.object, &tuple.relation)
            .iter()
            .any(|&grant| {
                self.valid.contains(grant)
                    && matches!(&self.log.op(grant).action, Action::Grant(given) if given == tuple)
                    && !self.log.revokes_of(tuple).iter().any(|&revoke| {
                        self.valid.contains(revoke) && !self.log.precedes(revoke, grant)
                    })
            })
    }

    /// The owner of `object` when a create of it counts in the whole log.
    pub fn counted_owner(&self, object: &D::Object) -> Option<D::Actor> {
        self.log
            .creates_of(object)
            .iter()
            .find(|&&create| self.valid.contains(create))
            .map(|&create| self.log.op(create).author.clone())
    }

    /// Whether the operation is not authorized in its own causal past.
    pub fn refused(&self, id: &D::OpId) -> bool {
        self.log
            .position(id)
            .is_some_and(|at| self.core.intake[at] == Some(false))
    }

    pub fn is_final(&self, id: &D::OpId) -> bool {
        self.log
            .position(id)
            .is_some_and(|at| self.core.finality.finals.contains(at))
    }

    /// What the whole log says.
    pub fn evaluation(&self) -> Result<Evaluation<D>> {
        self.evaluator()
            .evaluation_of(&all(self.log.len()), &self.valid)
    }

    /// Whether `actor` holds `permission` on `object` in the whole log: its
    /// owner while its create counts, or as the permission's expression
    /// says over the valid tuples.
    pub fn holds_permission(
        &self,
        object: &D::Object,
        actor: &D::Actor,
        permission: &str,
    ) -> Result<bool> {
        crate::document::holds_in_whole(&self.evaluator(), &self.valid, object, actor, permission)
    }

    /// Every actor that holds `permission` on `object` in the whole log, in
    /// order: its owner and the actors grants name, each asked as
    /// [`Self::holds_permission`] asks. The actor standing for everyone is
    /// listed when a grant to everyone gives the permission.
    pub fn holders(&self, object: &D::Object, permission: &str) -> Result<Vec<D::Actor>> {
        let mut candidates: std::collections::BTreeSet<D::Actor> =
            self.owner(object).into_iter().collect();
        for op in self.log.operations() {
            if let Action::Grant(Tuple {
                subject: crate::Subject::Actor(actor),
                ..
            }) = &op.action
            {
                candidates.insert(actor.clone());
            }
        }
        let mut holders = Vec::new();
        for actor in candidates {
            if self.holds_permission(object, &actor, permission)? {
                holders.push(actor);
            }
        }
        Ok(holders)
    }

    /// Whether `actor` holds `permission` on `object` in the view `pin` is
    /// the causal past of, as intake decides a block's standing: the
    /// standing a block pinning `pin` was admitted with.
    pub fn holds_in_pin(
        &self,
        pin: &[D::OpId],
        object: &D::Object,
        actor: &D::Actor,
        permission: &str,
    ) -> Result<bool> {
        crate::document::holds_in_pin(&self.evaluator(), pin, object, actor, permission)
    }

    /// Whether some create of `object` is final.
    pub fn create_final(&self, object: &D::Object) -> bool {
        self.log
            .creates_of(object)
            .iter()
            .any(|&at| self.core.finality.finals.contains(at))
    }

    /// What every block of `document` is, against the whole log.
    pub fn judge_document(&self, document: &Document<D>) -> Result<DocumentJudgement<D>> {
        crate::document::judge(&self.evaluator(), &self.valid, document)
    }

    /// Take in `op`, whose parents the log holds. `creator` binds the object
    /// a create names to its creator, as the document's first block does.
    pub fn add(&mut self, op: Operation<D>, creator: Option<D::Actor>) -> Result<Added<D>> {
        let withdraws = matches!(&op.action, Action::Revoke(_) | Action::Bump(_));
        // What an object is (its collection, owner and links) comes from its
        // bound create wherever that is in the log, so a create of an object
        // that is already created or already named changes what operations
        // held before read of it.
        let again = match &op.action {
            Action::Create(create) => {
                !self.log.creates_of(&create.object).is_empty() || self.log.names(&create.object)
            }
            _ => false,
        };
        if let (Action::Create(create), Some(creator)) = (&op.action, creator) {
            self.context.bind(create.object.clone(), creator);
        }
        let at = self.log.extend(op)?;
        if again {
            self.judge_again()?;
            return Ok(Added::Again);
        }
        self.core.derived.extend(&self.log, &self.context, at);
        let facts = crate::facts::Facts::new(&self.log, &self.context, &self.core.derived);
        decide(&facts, &mut self.core.finality, at)?;
        self.core.intake.push(None);
        let admitted = self.core.judge_intake(&self.log, &self.context, at)?;
        self.core.intake[at] = Some(admitted);
        // A withdrawal its own past does not authorize is never valid, so it
        // withdraws nothing: only an admitted one is judged from the start.
        if withdraws && admitted {
            let valid = Evaluator::borrowed(&self.log, &self.context, &self.core)
                .valid_in(&all(self.log.len()))?;
            let before = std::mem::replace(&mut self.valid, valid);
            let changed = (0..self.log.len())
                .filter(|&op| before.contains(op) != self.valid.contains(op))
                .map(|op| self.log.op(op).id.clone())
                .collect();
            return Ok(Added::Withdrew { changed });
        }
        let all = all(self.log.len());
        let judged = self.core.judged(&self.log, &self.context);
        let valid = View::seeded(&judged, &self.core.intake, &all, &self.valid, at).valid(at)?;
        if valid {
            self.valid.insert(at);
        }
        let evaluator = self.evaluator();
        let op = self.log.op(at);
        let tuple = match &op.action {
            Action::Grant(tuple) if valid && !evaluator.cancelled(&all, at) => Some(tuple.clone()),
            _ => None,
        };
        let owner = match &op.action {
            Action::Create(create) if valid => Some((create.object.clone(), op.author.clone())),
            _ => None,
        };
        Ok(Added::One {
            admitted,
            valid,
            is_final: self.core.finality.finals.contains(at),
            tuple,
            owner,
        })
    }
}

impl<D> LogState<D>
where
    D: Domain,
{
    fn judge_again(&mut self) -> Result<()> {
        self.core = Core::new(&self.log, &self.context)?;
        self.valid = Evaluator::borrowed(&self.log, &self.context, &self.core)
            .valid_in(&all(self.log.len()))?;
        Ok(())
    }
}

fn all(len: usize) -> BitSet {
    let mut all = BitSet::new(len);
    for at in 0..len {
        all.insert(at);
    }
    all
}
