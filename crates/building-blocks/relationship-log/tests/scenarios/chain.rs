//! The fork rule (`alloy/policy_fork.als`, `good`): at a fork the lowest key
//! wins, what follows a loser is void, and the rest is one chain from the
//! genesis. PF2, PF3 and PF4 are about the rule itself, so they are checked
//! here; PF5 and PF6, about what it does to a log, are in `policy_fork`.

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use relationship_log::Chain;

fn settle(genesis: &str, held: &[(&str, Option<&str>)]) -> Chain<String> {
    Chain::settle(
        &genesis.to_owned(),
        held.iter()
            .map(|(item, follows)| ((*item).to_owned(), follows.map(str::to_owned))),
    )
}

fn names(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn a_chain_without_forks_is_in_force_in_order() {
    let chain = settle("g", &[("b", Some("a")), ("a", Some("g")), ("g", None)]);
    assert_eq!(chain.in_force(), ["g", "a", "b"]);
    assert_eq!(chain.current().map(String::as_str), Some("b"));
    assert_eq!(chain.position(&"a".to_owned()), Some(1));
    assert!(chain.void().is_empty() && chain.detached().is_empty());
    assert!(!chain.is_forked());
}

#[test]
fn the_lowest_follower_wins_and_a_losing_side_cannot_win_by_growing() {
    let chain = settle(
        "g",
        &[
            ("g", None),
            ("m", Some("g")),
            ("k", Some("g")),
            ("m1", Some("m")),
            ("m2", Some("m1")),
        ],
    );
    assert_eq!(chain.in_force(), ["g", "k"]);
    assert_eq!(chain.void(), &names(&["m", "m1", "m2"]));
    assert_eq!(
        chain.forks().get("g"),
        Some(&vec!["k".to_owned(), "m".to_owned()])
    );
    assert_eq!(chain.position(&"m".to_owned()), None);
}

#[test]
fn a_new_lower_follower_at_the_fork_is_the_only_way_to_change_the_winner() {
    let before = settle("g", &[("g", None), ("k", Some("g")), ("m", Some("g"))]);
    assert_eq!(before.current().map(String::as_str), Some("k"));
    let after = settle(
        "g",
        &[
            ("g", None),
            ("k", Some("g")),
            ("m", Some("g")),
            ("c", Some("g")),
        ],
    );
    assert_eq!(after.in_force(), ["g", "c"]);
    assert_eq!(after.void(), &names(&["k", "m"]));
}

#[test]
fn an_item_whose_history_is_not_held_is_detached() {
    let chain = settle("g", &[("g", None), ("b", Some("a")), ("x", None)]);
    assert_eq!(chain.in_force(), ["g"]);
    assert_eq!(chain.detached(), &names(&["b", "x"]));
    let without_genesis = settle("g", &[("a", Some("g"))]);
    assert!(without_genesis.in_force().is_empty());
    assert_eq!(without_genesis.detached(), &names(&["a"]));
}

/// A tree of items: item `i > 0` follows `parent[i] < i`, and is named by
/// `key[i]`, so a lower key is not an earlier item.
#[derive(Clone, Debug)]
struct Tree {
    parent: Vec<usize>,
    key: Vec<u8>,
    held: Vec<bool>,
}

fn trees() -> impl Strategy<Value = Tree> {
    (1usize..9).prop_flat_map(|size| {
        let parents: Vec<BoxedStrategy<usize>> = (0..size)
            .map(|at| {
                if at == 0 {
                    Just(0).boxed()
                } else {
                    (0..at).boxed()
                }
            })
            .collect();
        (
            parents,
            Just((0..size as u8).collect::<Vec<u8>>()).prop_shuffle(),
            proptest::collection::vec(proptest::bool::weighted(0.85), size),
        )
            .prop_map(|(parent, key, held)| Tree { parent, key, held })
    })
}

impl Tree {
    fn items(&self) -> Vec<(u8, Option<u8>)> {
        (0..self.key.len())
            .filter(|&at| self.held[at])
            .map(|at| {
                let follows = (at > 0).then(|| self.key[self.parent[at]]);
                (self.key[at], follows)
            })
            .collect()
    }

    fn settle(&self, items: Vec<(u8, Option<u8>)>) -> Chain<u8> {
        Chain::settle(&self.key[0], items)
    }
}

/// What every item held follows, by key.
fn follows_of(items: &[(u8, Option<u8>)]) -> BTreeMap<u8, Option<u8>> {
    items.iter().copied().collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// PF1's premise and PF3: the same items give the same chain in any
    /// order, and every item in force follows the one before it, so two
    /// items in force are never on different sides of a fork.
    #[test]
    fn one_chain_whatever_the_order(tree in trees(), seed in any::<u64>()) {
        let items = tree.items();
        let chain = tree.settle(items.clone());
        let mut shuffled = items.clone();
        let len = shuffled.len().max(1);
        shuffled.rotate_left((seed as usize) % len);
        if seed % 2 == 0 {
            shuffled.reverse();
        }
        prop_assert_eq!(&tree.settle(shuffled), &chain);
        let follows = follows_of(&items);
        for pair in chain.in_force().windows(2) {
            prop_assert_eq!(follows[&pair[1]], Some(pair[0]));
        }
        if let Some(first) = chain.in_force().first() {
            prop_assert_eq!(follows[first], None);
        }
    }

    /// Every held item is in force, void or detached, and only one of them;
    /// an item in force has no held sibling with a lower key, and a void one
    /// lost a fork or follows a void one.
    #[test]
    fn every_item_is_settled_once_by_the_rule(tree in trees()) {
        let items = tree.items();
        let chain = tree.settle(items.clone());
        let follows = follows_of(&items);
        for (item, parent) in &follows {
            let in_force = chain.position(item).is_some();
            let void = chain.void().contains(item);
            let detached = chain.detached().contains(item);
            prop_assert_eq!(u8::from(in_force) + u8::from(void) + u8::from(detached), 1);
            let lower_sibling = parent.is_some()
                && follows.iter().any(|(other, p)| p == parent && other < item);
            if in_force {
                prop_assert!(!lower_sibling);
            }
            if void {
                let parent_void = parent.is_some_and(|p| chain.void().contains(&p));
                prop_assert!(lower_sibling || parent_void);
            }
            let mut at = *item;
            let reaches = loop {
                match follows.get(&at) {
                    Some(Some(up)) => at = *up,
                    Some(None) => break at == tree.key[0],
                    None => break false,
                }
            };
            prop_assert_eq!(detached, !reaches);
        }
    }

    /// PF4: when each item's edges are a hierarchy together with those of
    /// every item it follows (the publish check), the items in force are a
    /// hierarchy together.
    #[test]
    fn the_items_in_force_are_a_hierarchy_together(
        tree in trees(),
        picks in proptest::collection::vec((0u8..4, 0u8..4), 0..24),
    ) {
        let size = tree.key.len();
        let mut edges: Vec<BTreeSet<(u8, u8)>> = vec![BTreeSet::new(); size];
        let mut picks = picks.into_iter();
        for at in 0..size {
            let mut ancestry: BTreeSet<(u8, u8)> = BTreeSet::new();
            let mut up = at;
            while up > 0 {
                up = tree.parent[up];
                ancestry.extend(edges[up].iter().copied());
            }
            for (from, to) in picks.by_ref().take(3) {
                let mut with = ancestry.clone();
                with.extend(edges[at].iter().copied());
                with.insert((from, to));
                if acyclic(&with) {
                    edges[at].insert((from, to));
                }
            }
        }
        let chain = tree.settle(tree.items());
        let by_key: BTreeMap<u8, usize> = (0..size).map(|at| (tree.key[at], at)).collect();
        let joined: BTreeSet<(u8, u8)> = chain
            .in_force()
            .iter()
            .flat_map(|key| edges[by_key[key]].iter().copied())
            .collect();
        prop_assert!(acyclic(&joined));
    }
}

fn acyclic(edges: &BTreeSet<(u8, u8)>) -> bool {
    let nodes: BTreeSet<u8> = edges.iter().flat_map(|(a, b)| [*a, *b]).collect();
    let mut remaining = edges.clone();
    let mut left = nodes;
    loop {
        let sink = left
            .iter()
            .copied()
            .find(|node| !remaining.iter().any(|(from, _)| from == node));
        let Some(sink) = sink else {
            return left.is_empty();
        };
        left.remove(&sink);
        remaining.retain(|(_, to)| *to != sink);
    }
}

/// PF2: without the rule, both sides of a fork would count, and two sides
/// that each pass the publish check can reverse each other. The rule keeps
/// one of them.
#[test]
fn the_two_sides_of_a_fork_may_disagree_and_only_one_is_in_force() {
    let sides: BTreeMap<&str, BTreeSet<(u8, u8)>> = BTreeMap::from([
        ("a", BTreeSet::from([(0, 1)])),
        ("b", BTreeSet::from([(1, 0)])),
    ]);
    let all: BTreeSet<(u8, u8)> = sides.values().flatten().copied().collect();
    assert!(!acyclic(&all));
    let chain = settle("g", &[("g", None), ("a", Some("g")), ("b", Some("g"))]);
    let in_force: BTreeSet<(u8, u8)> = chain
        .in_force()
        .iter()
        .filter_map(|key| sides.get(key.as_str()))
        .flatten()
        .copied()
        .collect();
    assert!(acyclic(&in_force));
    assert_eq!(chain.in_force(), ["g", "a"]);
}
