//! Which creates of an object its binding admits.
//!
//! An object is bound to its creator: the document's first block names or is
//! signed by them, and the caller gives that creator in the context. A create
//! of the object by anyone else is refused, never an input fault. Without a
//! creator given, the creates bind the object when they all have one author.
//!
//! The creator's own creates must agree on the collection and the links,
//! which the first block fixes. When they do not, the creator signed
//! contradictory creates, and none of them is admitted: no choice among them
//! would be a function of the set alone that a later create cannot overturn.

use rapidhash::{HashMapExt as _, RapidHashMap};

use crate::bitset::BitSet;
use crate::{Context, Domain, Log};

#[derive(Clone, Debug)]
pub(crate) struct Bindings<D>
where
    D: Domain,
{
    /// For each object with an admitted create, one of them: they all name
    /// the same author, collection and links.
    canonical: RapidHashMap<D::Object, usize>,
    /// Every create the binding of its object admits.
    bound: BitSet,
}

impl<D> Bindings<D>
where
    D: Domain,
{
    pub(crate) fn new(log: &Log<D>, context: &Context<D>) -> Self {
        let mut bindings = Self {
            canonical: RapidHashMap::new(),
            bound: BitSet::new(log.len()),
        };
        for (object, creates) in log.created() {
            bindings.bind(log, context, object, creates);
        }
        bindings
    }

    /// Settle `object`'s binding again, after a create of it was added.
    pub(crate) fn refresh(&mut self, log: &Log<D>, context: &Context<D>, object: &D::Object) {
        self.bound.grow(log.len());
        for &at in log.creates_of(object) {
            self.bound.remove(at);
        }
        self.canonical.remove(object);
        self.bind(log, context, object, log.creates_of(object));
    }

    fn bind(&mut self, log: &Log<D>, context: &Context<D>, object: &D::Object, creates: &[usize]) {
        let creator = match context.creator(object) {
            Some(creator) => creator,
            None => {
                let first = &log.op(creates[0]).author;
                if creates.iter().any(|&at| &log.op(at).author != first) {
                    return;
                }
                first
            }
        };
        let mut mine: Vec<usize> = creates
            .iter()
            .copied()
            .filter(|&at| &log.op(at).author == creator)
            .collect();
        mine.sort_by(|&a, &b| log.op(a).id.cmp(&log.op(b).id));
        let Some(&first) = mine.first() else {
            return;
        };
        if mine.iter().any(|&at| log.create(at) != log.create(first)) {
            return;
        }
        for &at in &mine {
            self.bound.insert(at);
        }
        self.canonical.insert(object.clone(), first);
    }

    /// The create that stands for `object`'s binding, when one is admitted.
    pub(crate) fn canonical(&self, object: &D::Object) -> Option<usize> {
        self.canonical.get(object).copied()
    }

    /// Whether the binding of its object admits the create at `at`.
    pub(crate) fn admits(&self, at: usize) -> bool {
        self.bound.contains(at)
    }
}
