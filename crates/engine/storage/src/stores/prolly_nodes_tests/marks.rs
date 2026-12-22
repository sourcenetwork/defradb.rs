//! A sweep's marks against roots published after it marked, and the cost of
//! a sweep while writers publish.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use prolly::{tree::DEFAULT_TARGET, Hash, Tree};

use super::{
    all_roots, entries, entry, mark, node_keys, publish, publish_tree, sweep, LiveRoots,
    LiveRootsFuture, ProllyNodes, NODES_PER_PAGE, NODES_PER_SWEEP, TREE,
};
use crate::backends::RegolithStore;
use crate::corekv::{engine_retry_options, RetryAttemptIO};
use crate::stores::prolly_nodes::node_key;
use crate::stores::prolly_nodes::reclaim::MARKS_FLOOR;

/// Every tree's stored roots, with a writer that publishes once, right
/// after the sweep's first read of them.
struct PublishedAfterTheRead {
    store: Arc<RegolithStore>,
    root: Hash,
    reads: AtomicUsize,
}

impl LiveRoots for PublishedAfterTheRead {
    fn read<'txn>(&'txn self, io: &'txn dyn RetryAttemptIO) -> LiveRootsFuture<'txn> {
        Box::pin(async move {
            let roots = all_roots(io, true).await?;
            if self.reads.fetch_add(1, Ordering::SeqCst) == 0 {
                let mut writer = ProllyNodes::new(Arc::clone(&self.store), engine_retry_options(5));
                publish(&mut writer, &[self.root]).await;
            }
            Ok(roots)
        })
    }
}

/// Every node `root` reaches.
async fn reach(store: &Arc<RegolithStore>, root: Hash) -> std::collections::BTreeSet<Hash> {
    let reader = ProllyNodes::new(Arc::clone(store), engine_retry_options(5));
    let mut reached = std::collections::BTreeSet::new();
    let mut pending = vec![root];
    while let Some(hash) = pending.pop() {
        if !reached.insert(hash) {
            continue;
        }
        let node = prolly::Store::get(&reader, &hash).await.unwrap().unwrap();
        if node.level > 0 {
            pending.extend(
                node.items
                    .iter()
                    .map(|item| Hash::from_slice(&item.value).unwrap()),
            );
        }
    }
    reached
}

async fn is_stored(store: &RegolithStore, hash: &Hash) -> bool {
    let reader = crate::corekv::Store::new_txn(store, true).await.unwrap();
    let stored = reader.get(&node_key(hash)).await.unwrap().is_some();
    reader.discard();
    stored
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.keeps_live")]
#[mantra_macros::req_test("defra.prolly.reclaim.under_publication")]
fn a_root_published_while_a_page_is_swept_keeps_the_old_nodes_it_names() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut regolith = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let first = Tree::build(&mut regolith, DEFAULT_TARGET, (0..5_000).map(entry))
            .await
            .unwrap();
        publish(&mut regolith, &[first.root().unwrap()]).await;
        let mut tree = first;
        tree.remove(&mut regolith, &entry(2_499).0).await.unwrap();
        let edited = tree;
        publish(&mut regolith, &[edited.root().unwrap()]).await;
        let mut marks = mark(&store).await;

        // The writer brings the removed entry back: the tree is the first
        // one again, and the nodes only it names sit unmarked on the page
        // until its root is published, right after the page reads the roots.
        let (key, value) = entry(2_499);
        tree.insert(&mut regolith, key, value).await.unwrap();
        assert_eq!(tree, first);
        let roots = Arc::new(PublishedAfterTheRead {
            store: Arc::clone(&store),
            root: first.root().unwrap(),
            reads: AtomicUsize::new(0),
        });
        let first_only: Vec<Hash> = reach(&store, first.root().unwrap())
            .await
            .difference(&reach(&store, edited.root().unwrap()).await)
            .copied()
            .collect();
        assert!(!first_only.is_empty());
        let marked_before = marks.len();

        let report = ProllyNodes::reclaim_with_roots(
            &*store,
            Arc::clone(&roots),
            &mut marks,
            None,
            NODES_PER_SWEEP,
        )
        .await
        .unwrap();
        assert_eq!(
            roots.reads.load(Ordering::SeqCst),
            2,
            "the publication re-ran the delete"
        );
        assert_eq!(report.caught_up, 0, "{report:?}");
        assert_eq!(report.remarked, first_only.len(), "{report:?}");
        assert_eq!(
            report.deleted, 0,
            "the edited tree was live when the sweep marked"
        );
        assert_eq!(
            report.marked,
            marked_before + first_only.len(),
            "the sweep keeps what its transaction marked"
        );
        for hash in &first_only {
            assert!(is_stored(&store, hash).await);
        }
        let fresh = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        assert_eq!(entries(&first, &fresh).await.len(), 5_000);

        let next = ProllyNodes::reclaim(&*store, &mut marks, None, NODES_PER_SWEEP)
            .await
            .unwrap();
        assert_eq!(
            (next.caught_up, next.remarked, next.deleted),
            (0, 0, 0),
            "the next page of the sweep reads none of those nodes again: {next:?}"
        );

        let report = sweep(&store).await;
        assert!(
            report.deleted > 0,
            "the next sweep drops the edited tree's own nodes"
        );
        assert_eq!(node_keys(&store).await.len(), report.marked);
        assert_eq!(entries(&first, &fresh).await.len(), 5_000);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.keeps_live")]
#[mantra_macros::req_test("defra.prolly.reclaim.deletes_unreachable")]
#[mantra_macros::req_test("defra.prolly.reclaim.under_publication")]
fn a_root_published_after_the_mark_keeps_the_nodes_it_adds() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut regolith = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let mut tree = Tree::build(&mut regolith, DEFAULT_TARGET, (0..5_000).map(entry))
            .await
            .unwrap();
        publish(&mut regolith, &[tree.root().unwrap()]).await;
        let dropped = reach(&store, tree.root().unwrap()).await;
        tree.remove(&mut regolith, &entry(100).0).await.unwrap();
        publish(&mut regolith, &[tree.root().unwrap()]).await;
        let marked_root = tree.root().unwrap();
        let marked = reach(&store, marked_root).await;
        let garbage: Vec<Hash> = dropped.difference(&marked).copied().collect();
        assert!(
            !garbage.is_empty(),
            "the first edit left nodes no root names"
        );

        let mut marks = mark(&store).await;
        assert_eq!(marks.len(), marked.len());
        for n in [1_000, 2_000, 3_000] {
            tree.remove(&mut regolith, &entry(n).0).await.unwrap();
            publish(&mut regolith, &[tree.root().unwrap()]).await;
        }
        let live = reach(&store, tree.root().unwrap()).await;
        let added: Vec<Hash> = live.difference(&marked).copied().collect();
        assert!(!added.is_empty());

        let roots = Arc::new(CountedRoots(AtomicUsize::new(0)));
        let report = ProllyNodes::reclaim_with_roots(
            &*store,
            Arc::clone(&roots),
            &mut marks,
            None,
            NODES_PER_SWEEP,
        )
        .await
        .unwrap();
        assert_eq!(report.transactions, 1, "the page has garbage to delete");
        assert_eq!(
            roots.0.load(Ordering::SeqCst),
            1,
            "one attempt for the delete transaction: nothing re-ran it"
        );
        assert_eq!(
            report.caught_up,
            added.len(),
            "only what the newer roots add is read, from a snapshot"
        );
        assert_eq!(report.remarked, 0, "the transaction reads no node");
        assert_eq!(report.marked, marked.len() + added.len());
        for hash in &garbage {
            assert!(
                !is_stored(&store, hash).await,
                "unnamed since before the mark"
            );
        }
        for hash in live.iter().chain(&marked) {
            assert!(is_stored(&store, hash).await);
        }
        // Besides the garbage, the page deletes the own nodes of the roots
        // published after the mark and replaced before it: none it read
        // names them.
        let kept = live.union(&marked).count();
        assert_eq!(report.deleted, report.scanned - kept);
        assert_eq!(node_keys(&store).await.len(), kept);
        let fresh = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        assert_eq!(entries(&tree, &fresh).await.len(), 4_996);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.deletes_unreachable")]
fn a_node_a_root_dropped_during_a_sweep_goes_in_the_next_one() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut regolith = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let mut tree = Tree::build(&mut regolith, DEFAULT_TARGET, (0..5_000).map(entry))
            .await
            .unwrap();
        publish(&mut regolith, &[tree.root().unwrap()]).await;
        let before = reach(&store, tree.root().unwrap()).await;
        let mut marks = mark(&store).await;
        tree.remove(&mut regolith, &entry(4_000).0).await.unwrap();
        publish(&mut regolith, &[tree.root().unwrap()]).await;
        let after = reach(&store, tree.root().unwrap()).await;
        let dropped: Vec<Hash> = before.difference(&after).copied().collect();
        assert!(!dropped.is_empty());

        let report = ProllyNodes::reclaim(&*store, &mut marks, None, NODES_PER_SWEEP)
            .await
            .unwrap();
        assert_eq!(
            report.deleted, 0,
            "the sweep marked them while their root was live"
        );
        let report = sweep(&store).await;
        assert_eq!(report.deleted, dropped.len());
        for hash in &dropped {
            assert!(!is_stored(&store, hash).await);
        }
        assert_eq!(node_keys(&store).await.len(), after.len());
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.marks_bound")]
#[mantra_macros::req_test("defra.prolly.reclaim.keeps_live")]
fn marks_that_outgrow_their_bound_are_marked_again() {
    /// Chunks this small give every tree thousands of nodes.
    const TARGET: std::num::NonZeroU32 = std::num::NonZeroU32::new(4).unwrap();
    /// Entries per tree: enough nodes that twice what the first mark found
    /// is more than twice `MARKS_FLOOR`, so the proportional bound decides.
    const ENTRIES: u32 = 20_000;
    fn round(round: u32) -> impl Iterator<Item = (Vec<u8>, Vec<u8>)> {
        (0..ENTRIES).map(move |n| {
            (
                n.to_be_bytes().to_vec(),
                format!("round-{round}-{n}").into_bytes(),
            )
        })
    }
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut regolith = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let first = Tree::build(&mut regolith, TARGET, round(0)).await.unwrap();
        publish(&mut regolith, &[first.root().unwrap()]).await;
        let mut marks = mark(&store).await;
        assert!(
            marks.len() > MARKS_FLOOR,
            "the first mark found {} nodes, so the floor would decide",
            marks.len()
        );
        let bound = 2 * marks.len();

        // Each round publishes a tree that shares no node with the last, so
        // each page's catch-up adds a whole tree to the marks.
        for n in 1.. {
            assert!(n < 64, "the marks never outgrew their bound");
            let tree = Tree::build(&mut regolith, TARGET, round(n)).await.unwrap();
            publish(&mut regolith, &[tree.root().unwrap()]).await;
            let live = reach(&store, tree.root().unwrap()).await;
            let before = marks.len();
            let page = ProllyNodes::reclaim(&*store, &mut marks, None, 1)
                .await
                .unwrap();
            assert_eq!(
                page.marked_again,
                before > bound,
                "{before} marks against a bound of {bound}"
            );
            assert!(
                page.marked <= bound + live.len(),
                "{} marks past a bound of {bound}",
                page.marked
            );
            if page.marked_again {
                assert_eq!(
                    page.marked,
                    live.len(),
                    "a fresh mark holds what the live root reaches, and nothing else"
                );
                let rest = ProllyNodes::reclaim(&*store, &mut marks, None, usize::MAX)
                    .await
                    .unwrap();
                assert!(!rest.marked_again && rest.deleted > 0, "{rest:?}");
                assert_eq!(
                    node_keys(&store).await.len(),
                    live.len(),
                    "the fresh marks keep the live tree and drop every earlier round's"
                );
                let fresh = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
                assert_eq!(entries(&tree, &fresh).await.len(), ENTRIES as usize);
                break;
            }
        }
    })
    .unwrap()
}

/// Counts the delete transaction's attempts: each reads the roots once.
struct CountedRoots(AtomicUsize);

impl LiveRoots for CountedRoots {
    fn read<'txn>(&'txn self, io: &'txn dyn RetryAttemptIO) -> LiveRootsFuture<'txn> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::SeqCst);
            all_roots(io, true).await
        })
    }
}

/// Sweeps over a 200,000-entry tree, in pages of [`NODES_PER_PAGE`], 1,024 and
/// [`NODES_PER_SWEEP`] keys, alone and while writers on other threads edit and
/// publish: one writer on the swept tree with a pause of 10, 1 or 0 ms
/// between publications, or that writer and 3 or 15 more, each editing a
/// tree of its own. Every row starts from a fresh store and tree. Run with
/// `--run-ignored only --no-capture`.
#[test]
#[ignore]
fn bench_sweep_while_writers_publish() {
    const BUILD: u32 = 200_000;
    const OWN: u32 = 1_000;
    const RUN: std::time::Duration = std::time::Duration::from_secs(5);
    const ROWS: [(usize, u64); 7] = [(0, 0), (1, 10), (1, 1), (4, 1), (16, 1), (1, 0), (4, 0)];
    for page_size in [NODES_PER_PAGE, 1024, NODES_PER_SWEEP] {
        for (writers, pause) in ROWS {
            // Every row starts from a store and a tree of its own, so what an
            // earlier row's writers left behind never reaches the next.
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let mut tree = workers::block_on(async {
                let mut owner = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
                let tree = Tree::build(&mut owner, DEFAULT_TARGET, (0..BUILD).map(entry))
                    .await
                    .unwrap();
                publish(&mut owner, &[tree.root().unwrap()]).await;
                tree
            })
            .unwrap();
            let next = Arc::new(std::sync::atomic::AtomicU32::new(BUILD));
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let published = Arc::new(AtomicUsize::new(0));
            // The first writer edits the swept tree.
            let swept = (writers > 0).then(|| {
                let (store, stop, published, next) = (
                    Arc::clone(&store),
                    Arc::clone(&stop),
                    Arc::clone(&published),
                    Arc::clone(&next),
                );
                std::thread::spawn(move || {
                    let mut owner = ProllyNodes::new(store, engine_retry_options(5));
                    while !stop.load(Ordering::SeqCst) {
                        workers::block_on(async {
                            let (key, value) = entry(next.fetch_add(1, Ordering::SeqCst));
                            tree.insert(&mut owner, key, value).await.unwrap();
                            if owner.publish(TREE, &[tree.root().unwrap()]).await.is_ok() {
                                published.fetch_add(1, Ordering::SeqCst);
                            }
                        })
                        .unwrap();
                        std::thread::sleep(std::time::Duration::from_millis(pause));
                    }
                    tree
                })
            });
            let others: Vec<_> = (1..writers)
                .map(|writer| {
                    let (store, stop, published) = (
                        Arc::clone(&store),
                        Arc::clone(&stop),
                        Arc::clone(&published),
                    );
                    std::thread::spawn(move || {
                        let name = format!("writer-{writer}").into_bytes();
                        let mut owner = ProllyNodes::new(store, engine_retry_options(5));
                        let mut own = workers::block_on(async {
                            let own = Tree::build(&mut owner, DEFAULT_TARGET, (0..OWN).map(entry))
                                .await
                                .unwrap();
                            publish_tree(&mut owner, &name, &[own.root().unwrap()]).await;
                            own
                        })
                        .unwrap();
                        let mut n = OWN;
                        while !stop.load(Ordering::SeqCst) {
                            workers::block_on(async {
                                let (key, value) = entry(n);
                                own.insert(&mut owner, key, value).await.unwrap();
                                if owner.publish(&name, &[own.root().unwrap()]).await.is_ok() {
                                    published.fetch_add(1, Ordering::SeqCst);
                                }
                            })
                            .unwrap();
                            n += 1;
                            std::thread::sleep(std::time::Duration::from_millis(pause));
                        }
                    })
                })
                .collect();
            let roots = Arc::new(CountedRoots(AtomicUsize::new(0)));
            let (sweeps, pages, failed, transactions) = workers::block_on(async {
                let began = web_time::Instant::now();
                let (mut sweeps, mut pages, mut failed, mut transactions) = (0, 0, 0, 0);
                let mut start = None;
                let mut sweep = None;
                while began.elapsed() < RUN {
                    let marks = match &mut sweep {
                        Some(marks) => marks,
                        None => sweep.insert(ProllyNodes::mark(&*store).await.unwrap()),
                    };
                    match ProllyNodes::reclaim_with_roots(
                        &*store,
                        Arc::clone(&roots),
                        marks,
                        start.clone(),
                        page_size,
                    )
                    .await
                    {
                        Ok(page) => {
                            pages += 1;
                            transactions += page.transactions;
                            start = page.next_start;
                            if start.is_none() {
                                sweeps += 1;
                                sweep = None;
                            }
                        }
                        Err(_) => failed += 1,
                    }
                }
                (sweeps, pages, failed, transactions)
            })
            .unwrap();
            stop.store(true, Ordering::SeqCst);
            if let Some(writer) = swept {
                tree = writer.join().unwrap();
            }
            for writer in others {
                writer.join().unwrap();
            }
            println!(
                "BENCH page={page_size} writers={writers} pause={pause}ms {sweeps} sweeps, {pages} pages, {failed} failed pages, {transactions} delete transactions, {} delete attempts, {} publishes in {RUN:?}",
                roots.0.load(Ordering::SeqCst),
                published.load(Ordering::SeqCst)
            );
        }
    }
}
