//! `alloy/doc_tiers.als`, predicate by predicate, over the valid sets the
//! library computes for the log (which `properties` of the log check
//! separately). The library's document judging must agree with it.

use std::collections::{BTreeMap, BTreeSet};

use relationship_log::{Action, Context, DocBlock, Evaluator, Log, Operation, Subject, Tuple};

use super::policy::{Rules, CO, DO, VERSION_2};
use super::DOC;
use crate::common::T;

type Ops = BTreeSet<String>;

/// A peer's holdings: operations `held` and blocks `blocks`.
pub struct Spec<'c> {
    ops: Vec<Operation<T>>,
    context: &'c Context<T>,
    first: &'c Rules,
    second: &'c Rules,
    held: Ops,
    blocks: Vec<DocBlock<T>>,
    /// `VA`: the valid set of `held`.
    whole: Ops,
    pv: BTreeMap<String, Ops>,
}

impl<'c> Spec<'c> {
    pub fn new(
        ops: &[Operation<T>],
        context: &'c Context<T>,
        rules: (&'c Rules, &'c Rules),
        held: &Ops,
        blocks: Vec<DocBlock<T>>,
    ) -> Self {
        let ops: Vec<Operation<T>> = ops
            .iter()
            .filter(|op| held.contains(&op.id))
            .cloned()
            .collect();
        let log = Log::new(ops.clone()).expect("log");
        let evaluator = Evaluator::new(&log, context).expect("evaluator");
        let whole = evaluator.whole().expect("whole").valid;
        let pv = blocks
            .iter()
            .map(|b| (b.id.clone(), evaluator.view(&b.pin).expect("view").valid))
            .collect();
        Self {
            ops,
            context,
            first: rules.0,
            second: rules.1,
            held: held.clone(),
            blocks,
            whole,
            pv,
        }
    }

    fn op(&self, id: &str) -> &Operation<T> {
        self.ops.iter().find(|op| op.id == id).expect("held")
    }

    /// `view[b]`: the pin and its causal past.
    pub fn view(&self, block: &DocBlock<T>) -> Ops {
        let mut seen = Ops::new();
        let mut stack: Vec<String> = block.pin.clone();
        while let Some(id) = stack.pop() {
            if seen.insert(id.clone()) {
                stack.extend(self.op(&id).parents.iter().cloned());
            }
        }
        seen
    }

    fn block(&self, id: &str) -> &DocBlock<T> {
        self.blocks.iter().find(|b| b.id == id).expect("block")
    }

    pub fn ancestors(&self, block: &DocBlock<T>) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut stack = block.parents.clone();
        while let Some(id) = stack.pop() {
            if seen.insert(id.clone()) {
                stack.extend(self.block(&id).parents.iter().cloned());
            }
        }
        seen
    }

    fn tuples(&self, valid: &Ops) -> BTreeSet<Tuple<T>> {
        let log = Log::new(self.ops.clone()).expect("log");
        Evaluator::new(&log, self.context)
            .expect("evaluator")
            .tuples(valid)
    }

    fn has(&self, valid: &Ops, relation: &str, actor: &str) -> bool {
        self.tuples(valid).contains(&Tuple {
            object: DOC.to_owned(),
            relation: relation.to_owned(),
            subject: Subject::Actor(actor.to_owned()),
        })
    }

    fn create_in(&self, valid: &Ops) -> bool {
        valid
            .iter()
            .any(|id| matches!(&self.op(id).action, Action::Create(c) if c.object == DOC))
    }

    /// `some bumps & S`: a bump by the collection's owner.
    fn newer(&self, view: &Ops) -> bool {
        view.iter().any(|id| {
            let op = self.op(id);
            op.author == CO && matches!(&op.action, Action::Bump(b) if b.version == VERSION_2)
        })
    }

    pub fn writer(&self, valid: &Ops, actor: &str, view: &Ops) -> bool {
        let rules = if self.newer(view) {
            self.second
        } else {
            self.first
        };
        self.create_in(valid)
            && (actor == DO || rules.writers.iter().any(|w| self.has(valid, w, actor)))
    }

    pub fn finalizer(&self, valid: &Ops, actor: &str) -> bool {
        self.create_in(valid) && (actor == DO || self.has(valid, "finalizer", actor))
    }

    pub fn final_doc(&self) -> bool {
        let log = Log::new(self.ops.clone()).expect("log");
        let evaluator = Evaluator::new(&log, self.context).expect("evaluator");
        self.ops.iter().any(|op| {
            matches!(&op.action, Action::Create(c) if c.object == DOC)
                && evaluator.is_final(&op.id) == Some(true)
        })
    }

    pub fn pv(&self, block: &DocBlock<T>) -> &Ops {
        &self.pv[&block.id]
    }

    pub fn pin_ok(&self, block: &DocBlock<T>) -> bool {
        let view = self.view(block);
        block
            .parents
            .iter()
            .all(|p| self.view(self.block(p)).is_subset(&view))
    }

    /// Intake as `04` states it: a writer's block, or a finalizer's in a
    /// document whose create is final; a delete only by the owner.
    pub fn intake(&self, block: &DocBlock<T>) -> bool {
        let pv = self.pv(block);
        let view = self.view(block);
        self.pin_ok(block)
            && (!block.delete || block.author == DO)
            && (self.writer(pv, &block.author, &view)
                || (self.final_doc() && self.finalizer(pv, &block.author)))
    }

    pub fn stamps(&self, block: &DocBlock<T>) -> bool {
        self.final_doc() && self.pin_ok(block) && self.finalizer(self.pv(block), &block.author)
    }

    /// The cut, among the blocks `among`.
    pub fn cut(&self, x: &DocBlock<T>, among: &BTreeSet<String>) -> bool {
        self.stamps(x)
            && among.iter().map(|id| self.block(id)).any(|m| {
                m.id != x.id
                    && self.stamps(m)
                    && !self.ancestors(m).contains(&x.id)
                    && self.pv(m).iter().any(|v| {
                        let op = self.op(v);
                        op.author == DO
                            && matches!(&op.action, Action::Revoke(t)
                                if t.object == DOC && t.relation == "finalizer"
                                    && t.subject == Subject::Actor(x.author.clone()))
                            && !self.view(x).contains(v)
                    })
            })
    }

    pub fn counts(&self, block: &DocBlock<T>, among: &BTreeSet<String>) -> bool {
        self.stamps(block) && !self.cut(block, among)
    }

    pub fn vouched(&self, x: &DocBlock<T>, among: &BTreeSet<String>) -> bool {
        among.iter().map(|id| self.block(id)).any(|f| {
            self.counts(f, among)
                && self.ancestors(f).contains(&x.id)
                && self.writer(self.pv(f), &x.author, &self.view(f))
        })
    }

    /// `valid[x, S, V, B]` with `S` and `V` this peer's.
    pub fn valid(&self, x: &DocBlock<T>, among: &BTreeSet<String>) -> bool {
        let view = self.view(x);
        let pinned: Ops = self.whole.intersection(&view).cloned().collect();
        self.intake(x)
            && self.create_in(&self.whole)
            && ((self.counts(x, among) && self.writer(self.pv(x), &x.author, &view))
                || self.vouched(x, among)
                || (self.writer(&pinned, &x.author, &view)
                    && self.writer(&self.whole, &x.author, &self.held)))
    }

    pub fn whole_valid(&self) -> &Ops {
        &self.whole
    }

    pub fn held(&self) -> &Ops {
        &self.held
    }
}
