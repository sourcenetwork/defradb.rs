//! The fork rule, for a policy's revisions and for a collection's versions
//! alike: which of the items a node holds are in force.
//!
//! Each item follows one earlier item, except the first (the genesis). When
//! two or more items follow the same one, the one with the lowest key wins;
//! the others are void, and so is everything that follows a void item. What
//! is left is one chain from the genesis, and its last item is the current
//! one. The winner is decided where the fork is, so a losing side cannot win
//! by growing. The answer depends only on the set of items held, never on
//! the order they arrived in.

use std::collections::{BTreeMap, BTreeSet};

use crate::Key;

/// What the fork rule makes of the items a node holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chain<K>
where
    K: Key,
{
    in_force: Vec<K>,
    positions: BTreeMap<K, usize>,
    void: BTreeSet<K>,
    detached: BTreeSet<K>,
    forks: BTreeMap<K, Vec<K>>,
}

impl<K> Chain<K>
where
    K: Key,
{
    /// Settle `held`, each item with the one it follows, as the history of
    /// `genesis`. An item whose history does not reach the genesis through
    /// held items is detached: it waits for what it follows.
    pub fn settle<I>(genesis: &K, held: I) -> Self
    where
        I: IntoIterator<Item = (K, Option<K>)>,
    {
        let held: BTreeMap<K, Option<K>> = held.into_iter().collect();
        let mut followers: BTreeMap<&K, Vec<&K>> = BTreeMap::new();
        for (item, follows) in &held {
            if let Some(follows) = follows {
                followers.entry(follows).or_default().push(item);
            }
        }
        let mut chain = Self {
            in_force: Vec::new(),
            positions: BTreeMap::new(),
            void: BTreeSet::new(),
            detached: BTreeSet::new(),
            forks: BTreeMap::new(),
        };
        let mut reached: BTreeSet<&K> = BTreeSet::new();
        if matches!(held.get(genesis), Some(None)) {
            let mut at = genesis;
            loop {
                reached.insert(at);
                chain.positions.insert(at.clone(), chain.in_force.len());
                chain.in_force.push(at.clone());
                let Some(next) = followers.get(at) else {
                    break;
                };
                if next.len() > 1 {
                    chain
                        .forks
                        .insert(at.clone(), next.iter().map(|k| (*k).clone()).collect());
                }
                let (winner, losers) = next.split_first().expect("a follower");
                for loser in losers {
                    chain.void_from(loser, &followers, &mut reached);
                }
                at = winner;
            }
        }
        chain.detached = held
            .keys()
            .filter(|item| !reached.contains(item))
            .cloned()
            .collect();
        chain
    }

    fn void_from<'k>(
        &mut self,
        item: &'k K,
        followers: &BTreeMap<&'k K, Vec<&'k K>>,
        reached: &mut BTreeSet<&'k K>,
    ) {
        let mut stack = vec![item];
        while let Some(at) = stack.pop() {
            reached.insert(at);
            self.void.insert(at.clone());
            if let Some(next) = followers.get(at) {
                if next.len() > 1 {
                    self.forks
                        .insert(at.clone(), next.iter().map(|k| (*k).clone()).collect());
                }
                stack.extend(next.iter().copied());
            }
        }
    }

    /// The items in force, the genesis first and the current one last. Empty
    /// when the genesis is not held.
    pub fn in_force(&self) -> &[K] {
        &self.in_force
    }

    /// The last item in force.
    pub fn current(&self) -> Option<&K> {
        self.in_force.last()
    }

    /// Where `item` is on the chain in force, the genesis at 0; `None` when
    /// it is void, detached or not held.
    pub fn position(&self, item: &K) -> Option<usize> {
        self.positions.get(item).copied()
    }

    /// Items that lost a fork, and everything that follows one.
    pub fn void(&self) -> &BTreeSet<K> {
        &self.void
    }

    /// Items whose history does not reach the genesis among those held.
    pub fn detached(&self) -> &BTreeSet<K> {
        &self.detached
    }

    /// Every held item two or more held items follow, with those followers,
    /// lowest first: the winner, then the losers.
    pub fn forks(&self) -> &BTreeMap<K, Vec<K>> {
        &self.forks
    }

    pub fn is_forked(&self) -> bool {
        !self.forks.is_empty()
    }
}
