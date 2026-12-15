//! `alloy/linked_create_and.als`, predicate by predicate, over small logs.
//! It covers `tiers.als` (one collection, documents under it) and
//! `linked_create.als` (one link) as special cases. Sets of operations are
//! bit masks. Written apart from the library, to be compared with it.
//!
//! One change: a collection's create is given (09-collection-identity), so
//! where the model asks for a create of a root object in some set, this
//! takes it as there.

use crate::common::model::Flags;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Own,
    Cr,
    SCr,
    Mg,
    Wr,
}

#[derive(Clone, Copy, Debug)]
pub enum Act {
    Grant { obj: usize, kind: Kind, subj: usize },
    Revoke { obj: usize, kind: Kind, subj: usize },
    Bump { on: usize },
}

#[derive(Clone, Debug)]
pub struct Obj {
    pub parent: Option<usize>,
    pub parent2: Option<usize>,
    pub creator: usize,
    pub home: usize,
}

#[derive(Clone, Debug)]
pub struct Op {
    pub author: usize,
    pub parents: Vec<usize>,
    pub act: Act,
}

/// A log of the model. Every parent has a lower index than its child.
#[derive(Clone, Debug)]
pub struct Model {
    pub objs: Vec<Obj>,
    pub ops: Vec<Op>,
    pub m: [Flags; 2],
}

pub fn bit(at: usize) -> u64 {
    1 << at
}

pub fn has(set: u64, at: usize) -> bool {
    set & bit(at) != 0
}

pub struct Spec<'m> {
    pub model: &'m Model,
    pub past: Vec<u64>,
    pub bumps: u64,
}

impl<'m> Spec<'m> {
    pub fn new(model: &'m Model) -> Self {
        let mut past = vec![0u64; model.ops.len()];
        for (at, op) in model.ops.iter().enumerate() {
            for &parent in &op.parents {
                past[at] |= bit(parent) | past[parent];
            }
        }
        let mut spec = Self {
            model,
            past,
            bumps: 0,
        };
        for at in 0..model.ops.len() {
            if let Act::Bump { on } = model.ops[at].act {
                if spec.is_root(on) && model.ops[at].author == model.objs[on].creator {
                    spec.bumps |= bit(at);
                }
            }
        }
        spec
    }

    pub fn len(&self) -> usize {
        self.model.ops.len()
    }

    pub fn all(&self) -> u64 {
        (1u64 << self.len()) - 1
    }

    pub fn closure(&self, at: usize) -> u64 {
        self.past[at] | bit(at)
    }

    pub fn is_root(&self, obj: usize) -> bool {
        self.model.objs[obj].parent.is_none()
    }

    pub fn up(&self, obj: usize) -> impl Iterator<Item = usize> + '_ {
        let o = &self.model.objs[obj];
        o.parent.into_iter().chain(o.parent2)
    }

    pub fn author(&self, at: usize) -> usize {
        self.model.ops[at].author
    }

    /// (obj, kind, subj, is a grant) of an edit.
    pub fn edit(&self, at: usize) -> Option<(usize, Kind, usize, bool)> {
        match self.model.ops[at].act {
            Act::Grant { obj, kind, subj } => Some((obj, kind, subj, true)),
            Act::Revoke { obj, kind, subj } => Some((obj, kind, subj, false)),
            Act::Bump { .. } => None,
        }
    }

    pub fn is_create(&self, at: usize) -> bool {
        matches!(self.edit(at), Some((_, Kind::Own, _, true)))
    }

    pub fn is_grant(&self, at: usize) -> bool {
        matches!(self.edit(at), Some((_, _, _, true)))
    }

    pub fn is_revoke(&self, at: usize) -> bool {
        matches!(self.edit(at), Some((_, _, _, false)))
    }

    pub fn bumps_for(&self, at: usize) -> u64 {
        let Some((obj, ..)) = self.edit(at) else {
            return 0;
        };
        let home = self.model.objs[obj].home;
        (0..self.len())
            .filter(|&b| has(self.bumps, b))
            .filter(|&b| matches!(self.model.ops[b].act, Act::Bump { on } if on == home))
            .fold(0, |set, b| set | bit(b))
    }

    pub fn newer(&self, at: usize) -> bool {
        self.bumps_for(at) & self.past[at] != 0
    }

    fn flags(&self, at: usize) -> Flags {
        self.model.m[usize::from(self.newer(at))]
    }

    pub fn cancels(&self, v: usize, g: usize) -> bool {
        match (self.edit(v), self.edit(g)) {
            (Some((vo, vk, vs, false)), Some((go, gk, gs, true))) => {
                vo == go && vk == gk && vs == gs && !has(self.past[g], v)
            }
            _ => false,
        }
    }

    fn relies(&self, valid: u64, g: usize, x: usize) -> bool {
        let Some((_, _, subj, true)) = self.edit(g) else {
            return false;
        };
        has(valid & self.past[x], g)
            && subj == self.author(x)
            && (0..self.len())
                .filter(|&v| has(valid, v) && self.is_revoke(v))
                .all(|v| !self.cancels(v, g) || has(self.past[v], x))
    }

    /// The author of `x` owns the linked document `p`, whose create is in
    /// `set` and in `x`'s past: the owner holds every permission on it
    /// (decision 3 of `11-decisions-after-stage-2.md`; the models ask for a
    /// grant). A collection's owner holds none of its relations.
    fn owns_link(&self, set: u64, x: usize, p: usize) -> bool {
        !self.is_root(p)
            && self.author(x) == self.model.objs[p].creator
            && self.create_in(set, x, p)
    }

    fn create_via(&self, valid: u64, x: usize, p: usize) -> bool {
        if self.owns_link(valid, x, p) {
            return true;
        }
        let cr_own = self.flags(x).cr_own;
        (0..self.len()).any(|g| match self.edit(g) {
            Some((obj, kind, _, true)) => {
                self.relies(valid, g, x)
                    && obj == p
                    && (kind == Kind::SCr || (kind == Kind::Cr && cr_own))
            }
            _ => false,
        })
    }

    fn create_ok(&self, valid: u64, x: usize) -> bool {
        let (obj, ..) = self.edit(x).expect("create");
        self.is_root(obj) || self.up(obj).all(|p| self.create_via(valid, x, p))
    }

    /// Some create of `obj` in `set` and in the past of `x`; given for a root.
    pub fn create_in(&self, set: u64, x: usize, obj: usize) -> bool {
        self.is_root(obj)
            || (0..self.len()).any(|c| {
                has(set & self.past[x], c)
                    && self.is_create(c)
                    && self.edit(c).is_some_and(|(o, ..)| o == obj)
            })
    }

    fn edit_ok(&self, valid: u64, x: usize) -> bool {
        let (obj, kind, ..) = self.edit(x).expect("edit");
        let owner = self.author(x) == self.model.objs[obj].creator && self.create_in(valid, x, obj);
        let manager = kind == Kind::Wr
            && self.flags(x).mg_wr
            && (0..self.len()).any(|g| {
                self.relies(valid, g, x)
                    && matches!(self.edit(g), Some((o, Kind::Mg, _, true)) if o == obj)
            });
        owner || manager
    }

    pub fn authorized(&self, valid: u64, x: usize) -> bool {
        if has(self.bumps, x) {
            return true;
        }
        match self.edit(x) {
            None => false,
            Some(_) if self.is_create(x) => self.create_ok(valid, x),
            Some(_) => self.edit_ok(valid, x),
        }
    }

    pub fn strong_via(&self, finals: u64, c: usize, p: usize) -> bool {
        if self.owns_link(finals, c, p) {
            return true;
        }
        (0..self.len()).any(|g| {
            let Some((obj, kind, subj, true)) = self.edit(g) else {
                return false;
            };
            has(finals & self.past[c], g)
                && obj == p
                && kind == Kind::SCr
                && subj == self.author(c)
                && !(0..self.len()).any(|v| {
                    has(finals & self.past[c], v) && self.is_revoke(v) && self.cancels(v, g)
                })
        })
    }

    fn final_ok(&self, finals: u64, x: usize) -> bool {
        if has(self.bumps, x) {
            return true;
        }
        let Some((obj, ..)) = self.edit(x) else {
            return false;
        };
        if self.is_create(x) {
            return self.is_root(obj) || self.up(obj).all(|p| self.strong_via(finals, x, p));
        }
        self.author(x) == self.model.objs[obj].creator && self.create_in(finals, x, obj)
    }

    pub fn final_def(&self, finals: u64) -> bool {
        (0..self.len()).all(|x| has(finals, x) == self.final_ok(finals, x))
    }

    pub fn revision_withdrawn(&self, x: usize, among: u64) -> bool {
        self.edit(x).is_some()
            && !self.newer(x)
            && (0..self.len()).any(|b| has(self.bumps_for(x) & among, b) && !has(self.past[b], x))
    }

    pub fn stands(&self, finals: u64, valid: u64, x: usize, among: u64) -> bool {
        has(finals, x) || (self.authorized(valid, x) && !self.revision_withdrawn(x, among))
    }

    /// The model's `fix[S, V]`, given the final set and each operation's
    /// intake verdict.
    pub fn fix(&self, finals: u64, admitted: u64, view: u64, valid: u64) -> bool {
        valid & !view == 0
            && (0..self.len()).filter(|&x| has(view, x)).all(|x| {
                has(valid, x)
                    == (has(admitted, x) && self.stands(finals, valid, x, self.bumps & view))
            })
    }

    /// The model's intake constraint for `y`, given `L[x]` for every `x` in
    /// its past.
    pub fn intake_ok(&self, finals: u64, intake: &[u64], y: usize, own: u64) -> bool {
        let view = self.closure(y);
        let among = self.bumps & view;
        own & !view == 0
            && (0..self.len())
                .filter(|&x| has(self.past[y], x))
                .all(|x| has(own, x) == (has(intake[x], x) && self.stands(finals, own, x, among)))
            && has(own, y) == self.stands(finals, own, y, among)
    }
}

/// Every subset of `set`.
pub fn subsets(set: u64) -> impl Iterator<Item = u64> {
    let mut next = Some(set);
    std::iter::from_fn(move || {
        let current = next?;
        next = (current != 0).then(|| (current - 1) & set);
        Some(current)
    })
}
