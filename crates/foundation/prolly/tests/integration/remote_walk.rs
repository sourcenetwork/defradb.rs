use crate::common;

use std::{
    collections::BTreeMap,
    future::Future,
    num::{NonZeroU32, NonZeroUsize},
    sync::Arc,
    task::{Context, Poll, Waker},
};

use common::run;
use prolly::{
    diff, tree::DEFAULT_TARGET, Difference, Error, Fault, Hash, Item, MemStore, Node, Occupancy,
    Progress, RemoteWalk, Store, Tree, MAX_CHUNK_BYTES, MAX_LEVEL,
};
use proptest::prelude::*;

fn key(k: u16) -> Vec<u8> {
    k.to_be_bytes().to_vec()
}

async fn build(store: &mut MemStore, target: NonZeroU32, map: &BTreeMap<u16, u8>) -> Tree {
    Tree::build(store, target, map.iter().map(|(k, v)| (key(*k), vec![*v])))
        .await
        .unwrap()
}

/// What one walk did: its differences, the peer nodes and bytes it read, the
/// round trips it took, the most nodes it asked for in one, and the most peer
/// nodes it held at once.
struct Walked {
    differences: Vec<Difference>,
    nodes: usize,
    bytes: usize,
    rounds: usize,
    widest: usize,
    /// The most peer nodes held at once beyond the open path to the next
    /// piece: what the frontier bounds.
    most_spare: usize,
    /// Whether a peer node open beside the next piece was held at once, not on
    /// the open path to it.
    sibling_open: bool,
}

/// A local store whose every read waits once before it answers, so a walk can
/// be dropped in the middle of one.
struct Yielding<'a>(&'a MemStore);

impl Store for Yielding<'_> {
    async fn get(&self, hash: &Hash) -> prolly::Result<Option<Arc<Node>>> {
        let mut waited = false;
        std::future::poll_fn(|cx| {
            if waited {
                return Poll::Ready(());
            }
            waited = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        })
        .await;
        self.0.get(hash).await
    }

    async fn put(&mut self, _node: Node) -> prolly::Result<Hash> {
        unreachable!("reading only")
    }
}

/// Records what a walk holds, failing when it spends more of its frontier than
/// it has: every peer node in hand but the open path to the next piece counts.
fn observe<S>(walk: &RemoteWalk<'_, S>, frontier: usize, walked: &mut Walked) -> Occupancy {
    let held = walk.occupancy();
    // Everything in hand but the open path to the next piece is what the
    // frontier bounds, so an open sibling counts against it too.
    let spare = held.held().saturating_sub(held.path);
    assert!(
        spare <= frontier,
        "spends {spare} of {frontier} on {held:?}"
    );
    walked.most_spare = walked.most_spare.max(spare);
    walked.sibling_open |= held.opened > held.path;
    held
}

/// Runs a walk of `local` against `remote` to the end, answering every ask
/// from `remote_store` in one round trip.
async fn walk(
    local_store: &MemStore,
    local: &Tree,
    remote_store: &MemStore,
    remote: &Tree,
    frontier: usize,
    page: usize,
) -> prolly::Result<Walked> {
    walk_in(
        local_store,
        local,
        remote_store,
        remote,
        frontier,
        page,
        false,
    )
    .await
}

/// [`walk`], or with `trickle` a harsher caller: it answers half of what is
/// asked each round, asks again after a full page, and drops every `advance`
/// after its first poll before running it again, while local reads wait.
async fn walk_in(
    local_store: &MemStore,
    local: &Tree,
    remote_store: &MemStore,
    remote: &Tree,
    frontier: usize,
    page: usize,
    trickle: bool,
) -> prolly::Result<Walked> {
    let frontier = NonZeroUsize::new(frontier).unwrap();
    let page = NonZeroUsize::new(page).unwrap();
    let yielding = Yielding(local_store);
    let mut walk = RemoteWalk::new(&yielding, local, remote.root(), frontier).await?;
    let mut walked = Walked {
        differences: Vec::new(),
        nodes: 0,
        bytes: 0,
        rounds: 0,
        widest: 0,
        most_spare: 0,
        sibling_open: false,
    };
    let mut backlog = Vec::new();
    loop {
        let mut out = Vec::new();
        let mut dropped = None;
        if trickle {
            let mut first = std::pin::pin!(walk.advance(&mut out, page));
            if let Poll::Ready(progress) =
                first.as_mut().poll(&mut Context::from_waker(Waker::noop()))
            {
                dropped = Some(progress);
            }
        }
        let progress = match dropped {
            Some(progress) => progress?,
            None => walk.advance(&mut out, page).await?,
        };
        assert!(out.len() <= page.get());
        walked.differences.extend(out);
        let wants = match progress {
            Progress::Done => return Ok(walked),
            Progress::Page if trickle => walk.wants(),
            Progress::Page => continue,
            Progress::Nodes => walk.wants(),
        };
        assert!(wants.len() <= frontier.get());
        walked.widest = walked.widest.max(wants.len());
        backlog.extend(wants);
        if progress != Progress::Nodes {
            continue;
        }
        assert!(!backlog.is_empty(), "a walk waiting on nodes has one asked");
        walked.rounds += 1;
        let answered = if trickle {
            backlog.len().div_ceil(2)
        } else {
            backlog.len()
        };
        for hash in backlog.drain(..answered) {
            let node = remote_store.get(&hash).await?.unwrap();
            walk.accept(&hash, &node.encode())?;
            walked.nodes += 1;
            walked.bytes += node.encoded_len();
        }
        observe(&walk, frontier.get(), &mut walked);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    #[mantra_macros::req_test("defra.prolly.remote_diff.differences")]
    #[mantra_macros::req_test("defra.prolly.remote_diff.pages")]
    #[mantra_macros::req_test("defra.prolly.remote_diff.resume")]
    fn the_walk_reports_what_diff_reports(
        target in 2u32..8,
        left in prop::collection::btree_map(0u16..400, 0u8..4, 0..300),
        right in prop::collection::btree_map(0u16..400, 0u8..4, 0..300),
        frontier in 1usize..6,
        page in 1usize..5,
        trickle in any::<bool>(),
    ) {
        run(async {
            let target = NonZeroU32::new(target).unwrap();
            let mut left_store = MemStore::new();
            let mut right_store = MemStore::new();
            let lhs = build(&mut left_store, target, &left).await;
            let rhs = build(&mut right_store, target, &right).await;
            let want = diff(&left_store, &lhs, &right_store, &rhs).await.unwrap();
            let walked = walk_in(&left_store, &lhs, &right_store, &rhs, frontier, page, trickle)
                .await
                .unwrap();
            prop_assert_eq!(walked.differences, want);
            Ok(())
        })?;
    }

    // Small edits on both sides of a shared base, the sync case: most peer
    // subtrees are held locally and skipped unread.
    #[test]
    #[mantra_macros::req_test("defra.prolly.remote_diff.differences")]
    fn the_walk_matches_diff_after_a_few_edits_on_each_side(
        base in prop::collection::btree_map(0u16..3000, 0u8..4, 1000..1500),
        local_edits in prop::collection::btree_map(0u16..3000, prop::option::of(0u8..4), 1..6),
        remote_edits in prop::collection::btree_map(0u16..3000, prop::option::of(0u8..4), 1..6),
        frontier in 1usize..9,
    ) {
        run(async {
            let apply = |edits: &BTreeMap<u16, Option<u8>>| {
                let mut map = base.clone();
                for (k, v) in edits {
                    match v {
                        Some(v) => map.insert(*k, *v),
                        None => map.remove(k),
                    };
                }
                map
            };
            let mut left_store = MemStore::new();
            let mut right_store = MemStore::new();
            let lhs = build(&mut left_store, DEFAULT_TARGET, &apply(&local_edits)).await;
            let rhs = build(&mut right_store, DEFAULT_TARGET, &apply(&remote_edits)).await;
            let want = diff(&left_store, &lhs, &right_store, &rhs).await.unwrap();
            let walked = walk(&left_store, &lhs, &right_store, &rhs, frontier, 64).await.unwrap();
            prop_assert_eq!(walked.differences, want);
            Ok(())
        })?;
    }
}

/// Every byte of `tree`'s nodes, root first and each child once.
async fn tree_bytes(store: &MemStore, tree: &Tree) -> usize {
    let mut total = 0;
    let mut next: Vec<Hash> = tree.root().into_iter().collect();
    let mut seen = std::collections::BTreeSet::new();
    while let Some(hash) = next.pop() {
        if !seen.insert(hash) {
            continue;
        }
        let Some(node) = store.get(&hash).await.unwrap() else {
            continue;
        };
        total += node.encoded_len();
        if node.level > 0 {
            for item in &node.items {
                next.push(Hash::from_slice(&item.value).unwrap());
            }
        }
    }
    total
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.differences")]
#[mantra_macros::req_test("defra.prolly.remote_diff.rounds")]
fn equal_roots_ask_for_nothing() {
    run(async {
        let map: BTreeMap<u16, u8> = (0..500).map(|k| (k, 1)).collect();
        let mut left_store = MemStore::new();
        let mut right_store = MemStore::new();
        let lhs = build(&mut left_store, DEFAULT_TARGET, &map).await;
        let rhs = build(&mut right_store, DEFAULT_TARGET, &map).await;
        let walked = walk(&left_store, &lhs, &right_store, &rhs, 4, 16)
            .await
            .unwrap();
        assert!(walked.differences.is_empty());
        assert_eq!((walked.nodes, walked.rounds), (0, 0));
    });
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.rounds")]
fn one_changed_entry_reads_one_path_and_asks_one_level_per_round() {
    run(async {
        let base: BTreeMap<u16, u8> = (0..20_000).map(|k| (k, 1)).collect();
        let mut changed = base.clone();
        changed.insert(12_345, 2);
        let mut left_store = MemStore::new();
        let mut right_store = MemStore::new();
        let lhs = build(&mut left_store, DEFAULT_TARGET, &base).await;
        let rhs = build(&mut right_store, DEFAULT_TARGET, &changed).await;
        let walked = walk(&left_store, &lhs, &right_store, &rhs, 4096, 16)
            .await
            .unwrap();
        assert_eq!(
            walked.differences,
            vec![Difference {
                key: key(12_345),
                left: Some(vec![1]),
                right: Some(vec![2]),
            }]
        );
        let depth = right_store
            .get(&rhs.root().unwrap())
            .await
            .unwrap()
            .unwrap()
            .level as usize
            + 1;
        assert_eq!(walked.rounds, depth);
        assert!(walked.nodes <= depth + 2, "read {} nodes", walked.nodes);
        // Bytes as well as nodes and rounds: one changed entry reads one path,
        // so it moves a small share of the whole tree's bytes.
        let whole = tree_bytes(&right_store, &rhs).await;
        assert!(
            walked.bytes * 4 < whole,
            "read {} of {} bytes",
            walked.bytes,
            whole
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.frontier")]
fn the_frontier_caps_what_is_asked_for_and_held() {
    run(async {
        let right: BTreeMap<u16, u8> = (0..5_000).map(|k| (k, 1)).collect();
        let mut left_store = MemStore::new();
        let mut right_store = MemStore::new();
        let lhs = build(&mut left_store, DEFAULT_TARGET, &BTreeMap::new()).await;
        let rhs = build(&mut right_store, DEFAULT_TARGET, &right).await;
        for frontier in [1, 3, 16] {
            let walked = walk(&left_store, &lhs, &right_store, &rhs, frontier, 1000)
                .await
                .unwrap();
            assert_eq!(walked.differences.len(), 5_000);
            // The whole frontier occupancy, in one execution: `observe` checked
            // it after every answer, not only the size of one request.
            assert!(
                walked.most_spare <= frontier,
                "held {} peer nodes beyond the open path under a frontier of {frontier}",
                walked.most_spare
            );
            assert!(
                walked.widest <= frontier,
                "asked for {} at once",
                walked.widest
            );
        }
    });
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.frontier")]
fn an_open_sibling_never_takes_the_place_the_descent_needs() {
    run(async {
        // A wide peer tree against an empty local one: every internal node's
        // children are siblings, so the walk opens some off the next piece's
        // path. The frontier of 3 is CodeRabbit's example.
        let right: BTreeMap<u16, u8> = (0..40_000).map(|k| (k, 1)).collect();
        let mut left_store = MemStore::new();
        let mut right_store = MemStore::new();
        let lhs = build(&mut left_store, DEFAULT_TARGET, &BTreeMap::new()).await;
        let rhs = build(&mut right_store, DEFAULT_TARGET, &right).await;
        let walked = walk(&left_store, &lhs, &right_store, &rhs, 3, 1000)
            .await
            .unwrap();
        assert_eq!(walked.differences.len(), 40_000);
        assert!(
            walked.sibling_open,
            "the walk opened a sibling beside the open path"
        );
        assert!(
            walked.most_spare <= 3,
            "held {} peer nodes beyond the open path under a frontier of 3",
            walked.most_spare
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.frontier")]
fn a_frontier_of_one_still_walks() {
    run(async {
        let right: BTreeMap<u16, u8> = (0..20_000).map(|k| (k, 1)).collect();
        let mut left_store = MemStore::new();
        let mut right_store = MemStore::new();
        let lhs = build(&mut left_store, DEFAULT_TARGET, &BTreeMap::new()).await;
        let rhs = build(&mut right_store, DEFAULT_TARGET, &right).await;
        let want = diff(&left_store, &lhs, &right_store, &rhs).await.unwrap();
        let walked = walk(&left_store, &lhs, &right_store, &rhs, 1, 1000)
            .await
            .unwrap();
        assert_eq!(walked.differences, want);
        // Frontier 1 is the smallest: the walk still descends level by level,
        // holding at most one node beyond the open path to the next piece.
        assert_eq!(walked.most_spare, 1, "one node beyond the open path");
    });
}

fn leaf(keys: &[u8]) -> Node {
    Node {
        level: 0,
        items: keys
            .iter()
            .map(|k| Item {
                key: vec![*k],
                value: vec![0],
            })
            .collect(),
    }
}

fn child(node: &Node) -> Item {
    Item {
        key: node.last_key().to_vec(),
        value: node.hash().0.to_vec(),
    }
}

fn encoded(nodes: &[&Node]) -> Vec<Vec<u8>> {
    nodes.iter().map(|node| node.encode()).collect()
}

/// Walks an empty local tree against the peer root `root`, whose other nodes'
/// bytes are `nodes`, and returns the error the walk stops with.
fn refused(root: &Node, nodes: &[Vec<u8>]) -> Error {
    refused_by(&MemStore::new(), &Tree::empty(DEFAULT_TARGET), root, nodes)
}

/// [`refused`] against the local tree `local`.
fn refused_by(local_store: &MemStore, local: &Tree, root: &Node, nodes: &[Vec<u8>]) -> Error {
    run(async {
        let frontier = NonZeroUsize::new(16).unwrap();
        let root_hash = root.hash();
        let mut walk = RemoteWalk::new(local_store, local, Some(root_hash), frontier)
            .await
            .unwrap();
        loop {
            let mut out = Vec::new();
            match walk
                .advance(&mut out, NonZeroUsize::new(1000).unwrap())
                .await
            {
                Err(error) => return error,
                Ok(Progress::Done) => panic!("the walk took every node"),
                Ok(_) => {}
            }
            for hash in walk.wants() {
                let bytes = std::iter::once(root.encode())
                    .chain(nodes.iter().cloned())
                    .find(|bytes| Hash::of(bytes) == hash)
                    .unwrap();
                if let Err(error) = walk.accept(&hash, &bytes) {
                    return error;
                }
            }
        }
    })
}

fn fault(error: Error) -> Fault {
    match error {
        Error::BadRemoteNode { fault, .. } => fault,
        other => panic!("not a node check: {other:?}"),
    }
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.node_checks")]
fn a_peer_node_out_of_place_is_refused() {
    let a = leaf(&[1, 2]);
    let b = leaf(&[3, 4]);
    let parent = |items: Vec<Item>| Node { level: 1, items };

    let swapped = parent(vec![child(&b), child(&a)]);
    assert_eq!(
        fault(refused(&swapped, &encoded(&[&a, &b]))),
        Fault::Unsorted
    );

    let overlap = leaf(&[2, 4]);
    let root = parent(vec![child(&a), child(&overlap)]);
    assert_eq!(
        fault(refused(&root, &encoded(&[&a, &overlap]))),
        Fault::BelowLower
    );

    let mut lying = child(&b);
    lying.key = vec![5];
    let root = parent(vec![child(&a), lying]);
    assert_eq!(fault(refused(&root, &encoded(&[&a, &b]))), Fault::LastKey);

    let grand = Node {
        level: 2,
        items: vec![child(&a), child(&b)],
    };
    assert_eq!(
        fault(refused(&grand, &encoded(&[&a, &b]))),
        Fault::Level {
            expected: 1,
            found: 0
        }
    );

    let mut short = child(&a);
    short.value.truncate(31);
    let root = parent(vec![short, child(&b)]);
    assert_eq!(fault(refused(&root, &[])), Fault::ChildHash(31));

    let mut again = child(&a);
    again.key = vec![9];
    let twice = parent(vec![child(&a), again]);
    assert_eq!(fault(refused(&twice, &encoded(&[&a]))), Fault::Repeated);

    let towering = Node {
        level: MAX_LEVEL + 1,
        items: vec![child(&a), child(&b)],
    };
    assert_eq!(
        fault(refused(&towering, &[])),
        Fault::TooDeep(MAX_LEVEL + 1)
    );

    let single = parent(vec![child(&a)]);
    assert_eq!(fault(refused(&single, &encoded(&[&a]))), Fault::Uncollapsed);

    let to_bytes = |bytes: &[u8]| {
        let mut item = child(&b);
        item.value = Hash::of(bytes).0.to_vec();
        parent(vec![child(&a), item])
    };
    let empty = Node {
        level: 0,
        items: Vec::new(),
    }
    .encode();
    assert_eq!(
        fault(refused(&to_bytes(&empty), &[a.encode(), empty])),
        Fault::Empty
    );
    let mut garbage = b.encode();
    garbage.push(0);
    assert_eq!(
        fault(refused(&to_bytes(&garbage), &[a.encode(), garbage])),
        Fault::Encoding
    );

    let root = parent(vec![child(&a), child(&b)]);

    let big = |k: u8| Item {
        key: vec![k],
        value: vec![0; MAX_CHUNK_BYTES / 2],
    };
    let oversized = Node {
        level: 0,
        items: vec![big(1), big(2), big(3)],
    };
    assert!(matches!(
        fault(refused(&oversized, &[])),
        Fault::Oversized(_)
    ));

    let wrong = run(async {
        let local_store = MemStore::new();
        let local = Tree::empty(DEFAULT_TARGET);
        let frontier = NonZeroUsize::new(4).unwrap();
        let mut walk = RemoteWalk::new(&local_store, &local, Some(root.hash()), frontier)
            .await
            .unwrap();
        assert_eq!(
            walk.advance(&mut Vec::new(), NonZeroUsize::new(10).unwrap())
                .await,
            Ok(Progress::Nodes)
        );
        assert_eq!(walk.wants(), vec![root.hash()]);
        walk.accept(&root.hash(), &a.encode()).unwrap_err()
    });
    assert_eq!(fault(wrong), Fault::Hash(a.hash()));
}

/// A local tree of one-byte keys whose root sits over two leaves or more, and
/// that root.
fn two_levels() -> (MemStore, Tree, Node) {
    run(async {
        for target in 2..64 {
            let mut store = MemStore::new();
            let target = NonZeroU32::new(target).unwrap();
            let entries = (10u8..40).map(|k| (vec![k], vec![0]));
            let tree = Tree::build(&mut store, target, entries).await.unwrap();
            let root = store.get(&tree.root().unwrap()).await.unwrap().unwrap();
            if root.level == 1 {
                return (store, tree, (*root).clone());
            }
        }
        panic!("no target puts a root over the leaves");
    })
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.node_checks")]
fn a_peer_subtree_matching_the_local_root_must_fit_its_place() {
    let (store, local, root) = two_levels();
    let one = leaf(&[1]);
    let low = Node {
        level: 1,
        items: vec![child(&one)],
    };
    let mut short = child(&root);
    short.key = vec![20];
    let peer = Node {
        level: 2,
        items: vec![child(&low), short],
    };
    let error = refused_by(&store, &local, &peer, &encoded(&[&low, &one, &root]));
    assert_eq!(fault(error), Fault::LastKey);
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.node_checks")]
fn a_held_peer_subtree_must_start_above_the_key_before_it() {
    let (store, local, root) = two_levels();
    let second = run(async {
        let hash = Hash::from_slice(&root.items[1].value).unwrap();
        (*store.get(&hash).await.unwrap().unwrap()).clone()
    });
    let overlap = leaf(&[second.items[0].key[0]]);
    let peer = Node {
        level: 1,
        items: vec![child(&overlap), child(&second)],
    };
    let error = refused_by(&store, &local, &peer, &[overlap.encode()]);
    assert_eq!(
        error.to_string(),
        format!(
            "prolly tree node {} from a peer first key is not above the lower bound",
            second.hash()
        )
    );
    assert_eq!(
        error,
        Error::BadRemoteNode {
            hash: second.hash(),
            fault: Fault::BelowLower
        }
    );
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.differences")]
#[mantra_macros::req_test("defra.prolly.remote_diff.node_checks")]
fn a_chunk_closed_by_one_huge_item_is_accepted() {
    run(async {
        let mut right_store = MemStore::new();
        let entries = [
            (b"a".to_vec(), vec![0; MAX_CHUNK_BYTES]),
            (b"b".to_vec(), vec![1]),
            (b"c".to_vec(), vec![2]),
        ];
        let rhs = Tree::build(&mut right_store, DEFAULT_TARGET, entries)
            .await
            .unwrap();
        let left_store = MemStore::new();
        let lhs = Tree::empty(DEFAULT_TARGET);
        let want = diff(&left_store, &lhs, &right_store, &rhs).await.unwrap();
        let walked = walk(&left_store, &lhs, &right_store, &rhs, 4, 8)
            .await
            .unwrap();
        assert_eq!(walked.differences, want);
    });
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.node_checks")]
fn a_child_named_by_two_peer_nodes_is_refused() {
    let a = leaf(&[1, 2]);
    let first = Node {
        level: 1,
        items: vec![child(&a)],
    };
    let mut again = child(&a);
    again.key = vec![5];
    let second = Node {
        level: 1,
        items: vec![again],
    };
    let root = Node {
        level: 2,
        items: vec![child(&first), child(&second)],
    };
    let error = refused(&root, &encoded(&[&first, &second, &a]));
    assert_eq!(
        error,
        Error::BadRemoteNode {
            hash: second.hash(),
            fault: Fault::Repeated
        }
    );
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.unasked")]
fn a_node_not_asked_for_is_refused() {
    let a = leaf(&[1, 2]);
    let b = leaf(&[3, 4]);
    let root = Node {
        level: 1,
        items: vec![child(&a), child(&b)],
    };
    let walk_error = run(async {
        let local_store = MemStore::new();
        let local = Tree::empty(DEFAULT_TARGET);
        let mut walk = RemoteWalk::new(
            &local_store,
            &local,
            Some(root.hash()),
            NonZeroUsize::new(4).unwrap(),
        )
        .await
        .unwrap();
        let mut out = Vec::new();
        assert_eq!(
            walk.advance(&mut out, NonZeroUsize::new(10).unwrap()).await,
            Ok(Progress::Nodes)
        );
        let unasked = Hash([7; 32]);
        assert_eq!(
            walk.accept(&unasked, &a.encode()),
            Err(Error::UnaskedNode(unasked))
        );
        assert_eq!(walk.wants(), vec![root.hash()]);
        assert_eq!(walk.accept(&root.hash(), &root.encode()), Ok(()));
        assert_eq!(
            walk.accept(&root.hash(), &root.encode()),
            Err(Error::UnaskedNode(root.hash()))
        );
        walk.accept(&a.hash(), &root.encode())
    });
    assert_eq!(walk_error, Err(Error::UnaskedNode(a.hash())));
    assert_eq!(
        Error::UnaskedNode(a.hash()).to_string(),
        format!("prolly tree node {} was not asked for", a.hash())
    );
}

/// Runs a walk of `local` to the end against the peer root `root`, whose other
/// nodes are `nodes`, and returns its differences and every hash it asked for.
fn walk_nodes(
    local_store: &MemStore,
    local: &Tree,
    root: &Node,
    nodes: &[&Node],
) -> (Vec<Difference>, Vec<Hash>) {
    run(async {
        let frontier = NonZeroUsize::new(16).unwrap();
        let page = NonZeroUsize::new(1000).unwrap();
        let mut walk = RemoteWalk::new(local_store, local, Some(root.hash()), frontier)
            .await
            .unwrap();
        let (mut differences, mut asked) = (Vec::new(), Vec::new());
        loop {
            let mut out = Vec::new();
            let progress = walk.advance(&mut out, page).await.unwrap();
            differences.extend(out);
            match progress {
                Progress::Done => return (differences, asked),
                Progress::Page => {}
                Progress::Nodes => {
                    for hash in walk.wants() {
                        let node = std::iter::once(root)
                            .chain(nodes.iter().copied())
                            .find(|node| node.hash() == hash)
                            .unwrap();
                        walk.accept(&hash, &node.encode()).unwrap();
                        asked.push(hash);
                    }
                }
            }
        }
    })
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.gap")]
#[mantra_macros::req_test("defra.prolly.remote_diff.rounds")]
fn a_local_entry_before_a_held_subtree_is_reported() {
    let (store, local, root) = two_levels();
    let [first, second] = run(async {
        let mut leaves = Vec::new();
        for item in &root.items[..2] {
            let hash = Hash::from_slice(&item.value).unwrap();
            leaves.push((*store.get(&hash).await.unwrap().unwrap()).clone());
        }
        <[Node; 2]>::try_from(leaves).unwrap()
    });
    // The peer lacks the local first leaf's last entry, which falls between
    // its shortened first leaf and the second leaf it shares with us.
    let mut shortened = first.clone();
    let missing = shortened.items.pop().unwrap();
    let peer = Node {
        level: 1,
        items: vec![child(&shortened), child(&second)],
    };
    let (differences, asked) = walk_nodes(&store, &local, &peer, &[&shortened]);
    let held: std::collections::BTreeSet<&[u8]> = shortened
        .items
        .iter()
        .chain(&second.items)
        .map(|item| item.key.as_slice())
        .collect();
    let mut want = vec![Difference {
        key: missing.key.clone(),
        left: Some(missing.value.clone()),
        right: None,
    }];
    let rest = run(async { common::entries(&local, &store).await.unwrap() });
    want.extend(
        rest.into_iter()
            .filter(|item| item.key > missing.key && !held.contains(item.key.as_slice()))
            .map(|item| Difference {
                key: item.key,
                left: Some(item.value),
                right: None,
            }),
    );
    assert_eq!(differences, want);
    assert!(
        !asked.contains(&second.hash()),
        "the held leaf is never asked for"
    );
    assert_eq!(asked, vec![peer.hash(), shortened.hash()]);
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.pages")]
fn a_batch_of_arrived_nodes_opens_within_one_call() {
    run(async {
        // A peer tree wide and deep enough that one frontier's worth of arrived
        // nodes has thousands of children: the call that opens them must stop
        // at the slice, not queue them all.
        let right: BTreeMap<u16, u8> = (0..60_000).map(|k| (k, 1)).collect();
        let left_store = MemStore::new();
        let mut right_store = MemStore::new();
        let lhs = Tree::empty(DEFAULT_TARGET);
        let rhs = build(&mut right_store, DEFAULT_TARGET, &right).await;
        let want = diff(&left_store, &lhs, &right_store, &rhs).await.unwrap();
        let frontier = NonZeroUsize::new(64).unwrap();
        let page = NonZeroUsize::new(usize::MAX).unwrap();
        let mut walk = RemoteWalk::new(&left_store, &lhs, rhs.root(), frontier)
            .await
            .unwrap();
        let mut differences = Vec::new();
        let mut pages = 0;
        let mut queued_before = 0;
        loop {
            let mut out = Vec::new();
            let progress = walk.advance(&mut out, page).await.unwrap();
            differences.extend(out);
            match progress {
                Progress::Done => break,
                Progress::Nodes => {
                    for hash in walk.wants() {
                        let node = right_store.get(&hash).await.unwrap().unwrap();
                        walk.accept(&hash, &node.encode()).unwrap();
                    }
                }
                Progress::Page => {
                    pages += 1;
                    let queued = walk.occupancy().queued;
                    // One call never queues a whole batch's worth of children:
                    // the slice bounds what opening adds.
                    assert!(
                        queued <= queued_before + 4096,
                        "one call queued {queued}, from {queued_before}"
                    );
                    queued_before = queued;
                }
            }
        }
        assert_eq!(differences, want);
        assert!(pages > 0, "a page was returned");
    });
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.pages")]
fn one_call_does_at_most_a_slice_of_work() {
    run(async {
        // A peer tree whose leaves are far bigger than a call's remaining
        // slice: every call must stop at 4096 pieces of work, counting the
        // pieces it opens and the ones it reports, not just the page.
        let right: BTreeMap<u16, u8> = (0..60_000).map(|k| (k, 1)).collect();
        let left_store = MemStore::new();
        let mut right_store = MemStore::new();
        let lhs = Tree::empty(DEFAULT_TARGET);
        let rhs = build(&mut right_store, DEFAULT_TARGET, &right).await;
        let page = NonZeroUsize::new(usize::MAX).unwrap();
        let mut walk =
            RemoteWalk::new(&left_store, &lhs, rhs.root(), NonZeroUsize::new(1).unwrap())
                .await
                .unwrap();
        let mut differences = 0;
        let mut backlog = Vec::new();
        loop {
            let before = walk.occupancy();
            let mut out = Vec::new();
            let progress = walk.advance(&mut out, page).await.unwrap();
            let after = walk.occupancy();
            differences += out.len();
            let opened = after
                .opened
                .saturating_add(after.arrived)
                .saturating_sub(before.opened.saturating_add(before.arrived));
            let work = out.len() + after.queued.saturating_sub(before.queued) + opened;
            assert!(work <= 4096, "one call did {work} pieces of work");
            match progress {
                Progress::Done => break,
                Progress::Nodes => backlog.extend(walk.wants()),
                Progress::Page => backlog.extend(walk.wants()),
            }
            for hash in backlog.drain(..) {
                let node = right_store.get(&hash).await.unwrap().unwrap();
                walk.accept(&hash, &node.encode()).unwrap();
            }
        }
        assert_eq!(differences, 60_000);
    });
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.pages")]
fn advance_yields_on_a_long_run_of_equal_entries() {
    run(async {
        let map: BTreeMap<u16, u8> = (0..20_000).map(|k| (k, 1)).collect();
        let mut left_store = MemStore::new();
        let mut right_store = MemStore::new();
        let lhs = build(&mut left_store, NonZeroU32::new(2).unwrap(), &map).await;
        let rhs = build(&mut right_store, DEFAULT_TARGET, &map).await;
        assert_ne!(lhs.root(), rhs.root(), "other targets cut other chunks");
        let frontier = NonZeroUsize::new(4096).unwrap();
        let page = NonZeroUsize::new(usize::MAX).unwrap();
        let mut walk = RemoteWalk::new(&left_store, &lhs, rhs.root(), frontier)
            .await
            .unwrap();
        let mut yields = 0;
        loop {
            let mut out = Vec::new();
            let progress = walk.advance(&mut out, page).await.unwrap();
            assert!(out.is_empty(), "the same entries differ nowhere");
            match progress {
                Progress::Done => break,
                Progress::Page => yields += 1,
                Progress::Nodes => {
                    for hash in walk.wants() {
                        let node = right_store.get(&hash).await.unwrap().unwrap();
                        walk.accept(&hash, &node.encode()).unwrap();
                    }
                }
            }
        }
        assert!(yields >= 20_000 / 4096, "yielded {yields} times");
    });
}

#[test]
#[mantra_macros::req_test("defra.prolly.remote_diff.resume")]
fn a_dropped_advance_loses_nothing() {
    run(async {
        let left: BTreeMap<u16, u8> = (0..3000).map(|k| (k, (k % 3) as u8)).collect();
        let mut right = left.clone();
        for k in (0..3000).step_by(97) {
            right.insert(k, 9);
        }
        for k in (5..3000).step_by(211) {
            right.remove(&k);
        }
        let mut left_store = MemStore::new();
        let mut right_store = MemStore::new();
        let lhs = build(&mut left_store, DEFAULT_TARGET, &left).await;
        let rhs = build(&mut right_store, DEFAULT_TARGET, &right).await;
        let want = diff(&left_store, &lhs, &right_store, &rhs).await.unwrap();
        assert!(!want.is_empty());
        let walked = walk_in(&left_store, &lhs, &right_store, &rhs, 8, 3, true)
            .await
            .unwrap();
        assert_eq!(walked.differences, want);
    });
}
