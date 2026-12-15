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
            let creator = match context.creator(object) {
                Some(creator) => creator,
                None => {
                    let first = &log.op(creates[0]).author;
                    if creates.iter().any(|&at| &log.op(at).author != first) {
                        continue;
                    }
                    first
                }
            };
            let mine: Vec<usize> = creates
                .iter()
                .copied()
                .filter(|&at| &log.op(at).author == creator)
                .collect();
            let Some(&first) = mine.first() else {
                continue;
            };
            if mine.iter().any(|&at| log.create(at) != log.create(first)) {
                continue;
            }
            for &at in &mine {
                bindings.bound.insert(at);
            }
            bindings.canonical.insert(object.clone(), first);
        }
        bindings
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
