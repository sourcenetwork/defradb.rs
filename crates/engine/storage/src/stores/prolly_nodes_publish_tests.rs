use std::future::Future as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::Duration;

use prolly::{tree::DEFAULT_TARGET, Item, MemStore, Node, Store as _, Tree};

use super::schedule::{reclaim_page, run_schedule};
use super::tests::{
    entries, entry, mark, node_keys, publish, publish_tree, sweep, tree_roots, TREE,
};
use super::{node_key, order_key, roots_key, ProllyNodes, NODES_PER_SWEEP};
use crate::backends::RegolithStore;
use crate::corekv::{engine_retry_options, RetryAttemptError};

fn leaf() -> Node {
    Node {
        level: 0,
        items: vec![Item {
            key: b"k".to_vec(),
            value: b"v".to_vec(),
        }],
    }
}

async fn stored(store: &RegolithStore, node: &Node) -> Option<Vec<u8>> {
    let txn = crate::corekv::Store::new_txn(store, true).await.unwrap();
    let stored = txn.get(&node_key(&node.hash())).await.unwrap();
    txn.discard();
    stored.map(|bytes| bytes.to_vec())
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.with_root")]
fn a_put_is_readable_before_and_after_its_publish() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut regolith = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let node = leaf();
        let hash = regolith.put(node.clone()).await.unwrap();
        assert!(regolith.pending_bytes() > 0);
        assert_eq!(regolith.get(&hash).await.unwrap().as_deref(), Some(&node));
        assert_eq!(
            stored(&store, &node).await,
            None,
            "a put alone writes nothing"
        );

        publish(&mut regolith, &[hash]).await;
        assert_eq!(regolith.pending_bytes(), 0);
        assert_eq!(regolith.get(&hash).await.unwrap().as_deref(), Some(&node));
        assert_eq!(stored(&store, &node).await, Some(node.encode()));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.with_root")]
fn publication_only_stores_nodes_named_by_its_roots() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut writer = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let root = leaf();
        let mut abandoned = root.clone();
        abandoned.items[0].value = b"abandoned".to_vec();
        let hash = writer.put(root.clone()).await.unwrap();
        writer.put(abandoned.clone()).await.unwrap();

        publish(&mut writer, &[hash]).await;

        let snapshot = crate::corekv::Store::new_txn(&*store, true).await.unwrap();
        assert_eq!(
            &snapshot.get(&roots_key(TREE)).await.unwrap().unwrap()[..],
            &hash.0
        );
        assert_eq!(
            &snapshot.get(&node_key(&hash)).await.unwrap().unwrap()[..],
            root.encode().as_slice()
        );
        assert!(snapshot
            .get(&node_key(&abandoned.hash()))
            .await
            .unwrap()
            .is_none());
        snapshot.discard();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.per_tree")]
#[mantra_macros::req_test("defra.prolly.reclaim.keeps_live")]
#[mantra_macros::req_test("defra.prolly.reclaim.deletes_unreachable")]
fn a_sweep_keeps_every_trees_roots_until_a_tree_is_emptied() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut first_publisher = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let mut second_publisher = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let first = leaf();
        let first_root = first_publisher.put(first.clone()).await.unwrap();
        publish_tree(&mut first_publisher, b"first", &[first_root]).await;
        let mut second = leaf();
        second.items[0].value = b"second tree".to_vec();
        let second_root = second_publisher.put(second.clone()).await.unwrap();
        publish_tree(&mut second_publisher, b"second", &[second_root]).await;

        assert_eq!(
            tree_roots(&store, b"first").await,
            Some(first_root.0.to_vec()),
            "publishing the second tree left the first tree's roots alone"
        );
        assert_eq!(sweep(&store).await.deleted, 0);
        assert_eq!(stored(&store, &first).await, Some(first.encode()));
        assert_eq!(stored(&store, &second).await, Some(second.encode()));

        publish_tree(&mut first_publisher, b"first", &[]).await;
        assert_eq!(tree_roots(&store, b"first").await, None);
        assert_eq!(stored(&store, &first).await, Some(first.encode()));
        assert_eq!(sweep(&store).await.deleted, 1);
        assert_eq!(stored(&store, &first).await, None);
        assert_eq!(stored(&store, &second).await, Some(second.encode()));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.with_root")]
#[mantra_macros::req_test("defra.prolly.reclaim.keeps_live")]
fn an_edit_stores_nothing_until_the_transaction_that_publishes_its_root() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut regolith = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let mut tree = Tree::build(&mut regolith, DEFAULT_TARGET, (0..5_000).map(entry))
            .await
            .unwrap();
        assert!(node_keys(&store).await.is_empty(), "a build stores nothing");
        publish(&mut regolith, &[tree.root().unwrap()]).await;
        let built = node_keys(&store).await.len();

        tree.remove(&mut regolith, &entry(2_499).0).await.unwrap();
        assert_eq!(
            node_keys(&store).await.len(),
            built,
            "the edit's nodes wait"
        );
        // A page between the edit and its publication sees only the old tree,
        // all of it live: before the edit's nodes waited for their root, they
        // sat here unnamed, and the page deleted them.
        let report = sweep(&store).await;
        assert_eq!(report.deleted, 0, "{report:?}");

        publish(&mut regolith, &[tree.root().unwrap()]).await;
        let fresh = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        assert_eq!(entries(&tree, &fresh).await.len(), 4_999);
        let report = sweep(&store).await;
        assert!(report.deleted > 0, "the old tree's own nodes go");
        assert_eq!(entries(&tree, &fresh).await.len(), 4_999);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.with_root")]
fn a_missing_root_leaves_the_other_nodes_pending() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut regolith = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let node = leaf();
        let hash = regolith.put(node.clone()).await.unwrap();
        let pending = regolith.pending_bytes();

        let error = regolith
            .publish(TREE, &[prolly::Hash::of(b"missing"), hash])
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("is missing from the store"),
            "{error}"
        );
        assert_eq!(
            stored(&store, &node).await,
            None,
            "the nodes went with the root"
        );
        assert_eq!(regolith.pending_bytes(), pending);

        publish(&mut regolith, &[hash]).await;
        assert_eq!(stored(&store, &node).await, Some(node.encode()));
    })
    .unwrap()
}

/// A regolith store whose first `transact_retry` fails with an I/O error, or,
/// with `stall`, waits forever.
struct FailFirstWrite {
    inner: Arc<RegolithStore>,
    /// Transactions that run before the one that fails.
    skip: AtomicUsize,
    failed: AtomicBool,
    stall: bool,
}

impl crate::corekv::private::Sealed for FailFirstWrite {}

#[async_trait::async_trait]
impl crate::corekv::Store for FailFirstWrite {
    fn crdts(&self) -> &crdt::Crdts {
        self.inner.crdts()
    }

    async fn allocate(
        &self,
        key: &[u8],
        count: u64,
    ) -> crate::corekv::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> crate::corekv::Result<Box<dyn crate::corekv::Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: crate::corekv::RetryOptions,
        attempt: crate::corekv::RetryAttempt,
    ) -> Result<crate::corekv::RetryAttemptValue, RetryAttemptError> {
        let skipped = self
            .skip
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok();
        if !skipped && !self.failed.swap(true, Ordering::SeqCst) {
            if self.stall {
                std::future::pending::<()>().await;
            }
            return Err(RetryAttemptError::Storage(crate::corekv::Error::Other(
                "injected write failure".into(),
            )));
        }
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> crate::corekv::Result<()> {
        self.inner.close().await
    }
}

fn failing(regolith: &Arc<RegolithStore>, stall: bool) -> ProllyNodes {
    let store = Arc::new(FailFirstWrite {
        inner: Arc::clone(regolith),
        skip: AtomicUsize::new(0),
        failed: AtomicBool::new(false),
        stall,
    });
    ProllyNodes::new(store, engine_retry_options(5))
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.with_root")]
fn a_failed_publish_keeps_its_nodes_pending_and_the_next_publish_writes_them() {
    workers::block_on(async {
        let regolith = Arc::new(RegolithStore::in_memory().unwrap());
        let mut nodes = failing(&regolith, false);
        let node = leaf();
        let hash = nodes.put(node.clone()).await.unwrap();
        let pending = nodes.pending_bytes();
        assert!(pending > 0);

        let error = nodes.publish(TREE, &[hash]).await.unwrap_err();
        assert!(
            error.to_string().contains("injected write failure"),
            "{error}"
        );
        assert_eq!(nodes.pending_bytes(), pending, "nothing was written");
        assert_eq!(nodes.get(&hash).await.unwrap().as_deref(), Some(&node));

        nodes.publish(TREE, &[hash]).await.unwrap();
        assert_eq!(nodes.pending_bytes(), 0);
        assert_eq!(stored(&regolith, &node).await, Some(node.encode()));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.with_root")]
fn a_publish_dropped_before_its_commit_keeps_its_nodes_pending() {
    workers::block_on(async {
        let regolith = Arc::new(RegolithStore::in_memory().unwrap());
        let mut nodes = failing(&regolith, true);
        let node = leaf();
        let hash = nodes.put(node.clone()).await.unwrap();
        let pending = nodes.pending_bytes();

        {
            let roots = [hash];
            let mut publishing = std::pin::pin!(nodes.publish(TREE, &roots));
            let polled = publishing
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()));
            assert!(polled.is_pending(), "the commit waits");
        }
        assert_eq!(nodes.pending_bytes(), pending, "nothing was written");
        assert_eq!(
            nodes.get(&hash).await.unwrap().as_deref(),
            Some(&node),
            "a dropped publish loses no put"
        );

        nodes.publish(TREE, &[hash]).await.unwrap();
        assert_eq!(nodes.pending_bytes(), 0);
        assert_eq!(stored(&regolith, &node).await, Some(node.encode()));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.deletes_unreachable")]
fn pages_reclaim_every_node_the_live_root_left_behind() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut regolith = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let mut tree = Tree::build(&mut regolith, DEFAULT_TARGET, (0..5_000).map(entry))
            .await
            .unwrap();
        publish(&mut regolith, &[tree.root().unwrap()]).await;
        let removed = |n: &u32| n.is_multiple_of(500);
        for n in (0..5_000).filter(removed) {
            tree.remove(&mut regolith, &entry(n).0).await.unwrap();
            publish(&mut regolith, &[tree.root().unwrap()]).await;
        }
        // The same entries built afresh give the same nodes, so their count is
        // what the live root reaches.
        let mut memory = MemStore::new();
        let rebuilt = Tree::build(
            &mut memory,
            DEFAULT_TARGET,
            (0..5_000).filter(|n| !removed(n)).map(entry),
        )
        .await
        .unwrap();
        assert_eq!(rebuilt, tree);
        let before = node_keys(&store).await.len();
        assert!(before > memory.len(), "the edits left old nodes");

        let page = (before / 4).max(1);
        let mut marks = mark(&store).await;
        let mut start = None;
        loop {
            let report = ProllyNodes::reclaim(&*store, &mut marks, start, page)
                .await
                .unwrap();
            assert!(report.scanned <= page);
            start = report.next_start;
            if start.is_none() {
                break;
            }
        }

        assert_eq!(node_keys(&store).await.len(), memory.len());
        let fresh = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        assert_eq!(entries(&tree, &fresh).await.len(), 4_990);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.schedule")]
fn the_scheduler_reclaims_old_nodes_and_keeps_the_live_root() {
    let pool = workers::Pool::start(workers::Config::unplaced(1)).unwrap();
    pool.submit_and_wait(workers::Target::Worker(0), || async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut writer = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let mut tree = Tree::build(&mut writer, DEFAULT_TARGET, (0..3).map(entry))
            .await
            .unwrap();
        publish(&mut writer, &[tree.root().unwrap()]).await;
        tree.remove(&mut writer, &entry(1).0).await.unwrap();
        publish(&mut writer, &[tree.root().unwrap()]).await;
        assert_eq!(node_keys(&store).await.len(), 2);

        let committed = Arc::new(regolith::sync::Event::new());
        let schedule = workers::spawn_background(None, "prolly-reclaim", {
            let store = Arc::clone(&store);
            let committed = Arc::clone(&committed);
            move || async move {
                let _ = run_schedule(
                    crate::DynStore::from_arc(store),
                    Duration::from_millis(20),
                    1,
                    &mut |page| {
                        if page.deleted == 1 {
                            committed.set();
                        }
                    },
                )
                .await;
            }
        });
        workers::timeout(Duration::from_secs(2), committed.wait())
            .await
            .expect("the scheduled reclaim committed its deletion");
        assert_eq!(node_keys(&store).await.len(), 1);
        let reader = ProllyNodes::new(store, engine_retry_options(5));
        assert_eq!(entries(&tree, &reader).await.len(), 2);
        schedule.abort();
        workers::timeout(Duration::from_secs(2), schedule)
            .await
            .expect("the scheduled reclaim stopped")
            .unwrap();
    })
    .unwrap();
    pool.shutdown_blocking().unwrap();
}

#[path = "prolly_nodes_publish_tests/in_txn.rs"]
mod in_txn;
#[path = "prolly_nodes_publish_tests/reuse.rs"]
mod reuse;
#[path = "prolly_nodes_publish_tests/schedule.rs"]
mod schedule;
