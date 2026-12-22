//! The reclaim schedule: marks kept across a failed page, and a new mark per
//! sweep.

use std::future::Future as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::Duration;

use prolly::{tree::DEFAULT_TARGET, Tree};
use regolith::sync::SegQueue;

use super::{
    entries, entry, node_key, node_keys, publish, reclaim_page, run_schedule, FailFirstWrite,
    ProllyNodes, NODES_PER_SWEEP,
};
use crate::backends::RegolithStore;
use crate::corekv::engine_retry_options;
use crate::stores::prolly_nodes::Marks;

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.schedule")]
fn a_failed_page_keeps_the_sweeps_marks() {
    workers::block_on(async {
        let regolith = Arc::new(RegolithStore::in_memory().unwrap());
        let mut writer = ProllyNodes::new(Arc::clone(&regolith), engine_retry_options(5));
        let mut tree = Tree::build(&mut writer, DEFAULT_TARGET, (0..3).map(entry))
            .await
            .unwrap();
        publish(&mut writer, &[tree.root().unwrap()]).await;
        // The first leaf is left for the page to delete, so it reaches its
        // transaction.
        tree.remove(&mut writer, &entry(2).0).await.unwrap();
        publish(&mut writer, &[tree.root().unwrap()]).await;
        let store = FailFirstWrite {
            inner: Arc::clone(&regolith),
            skip: AtomicUsize::new(0),
            failed: AtomicBool::new(false),
            stall: false,
        };
        let mut sweep = None;
        let error = reclaim_page(&store, &mut sweep, None, NODES_PER_SWEEP)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("injected write failure"),
            "{error}"
        );
        assert_eq!(sweep.as_ref().map(Marks::len), Some(1));

        // A root published now is in no mark: a page that marked again would
        // find it in its snapshot, and one that kept the marks marks it itself.
        tree.remove(&mut writer, &entry(1).0).await.unwrap();
        publish(&mut writer, &[tree.root().unwrap()]).await;
        let page = reclaim_page(&store, &mut sweep, None, NODES_PER_SWEEP)
            .await
            .unwrap();
        assert_eq!(page.caught_up, 1, "the sweep kept its marks: {page:?}");
        assert_eq!(
            page.deleted, 1,
            "only the leaf no root named at the mark goes; the second was marked: {page:?}"
        );
        assert_eq!(page.marked, 2);
        assert_eq!(sweep.as_ref().map(Marks::len), Some(2));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.schedule")]
fn a_dropped_page_keeps_the_sweeps_marks() {
    workers::block_on(async {
        let regolith = Arc::new(RegolithStore::in_memory().unwrap());
        let mut writer = ProllyNodes::new(Arc::clone(&regolith), engine_retry_options(5));
        let mut tree = Tree::build(&mut writer, DEFAULT_TARGET, (0..3).map(entry))
            .await
            .unwrap();
        publish(&mut writer, &[tree.root().unwrap()]).await;
        tree.remove(&mut writer, &entry(2).0).await.unwrap();
        publish(&mut writer, &[tree.root().unwrap()]).await;
        let store = FailFirstWrite {
            inner: Arc::clone(&regolith),
            skip: AtomicUsize::new(0),
            failed: AtomicBool::new(false),
            stall: true,
        };
        let mut sweep = None;

        {
            let mut page = std::pin::pin!(reclaim_page(&store, &mut sweep, None, NODES_PER_SWEEP));
            let mut context = Context::from_waker(Waker::noop());
            for _ in 0..1_000 {
                let polled = page.as_mut().poll(&mut context);
                assert!(polled.is_pending(), "the page's transaction never finishes");
                if store.failed.load(Ordering::SeqCst) {
                    break;
                }
            }
            assert!(
                store.failed.load(Ordering::SeqCst),
                "the page reached its transaction"
            );
        }
        assert_eq!(
            sweep.as_ref().map(Marks::len),
            Some(1),
            "the marks outlive the dropped page"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.schedule")]
fn a_failed_page_runs_again_from_the_same_place() {
    let pool = workers::Pool::start(workers::Config::unplaced(1)).unwrap();
    pool.submit_and_wait(workers::Target::Worker(0), || async {
        let regolith = Arc::new(RegolithStore::in_memory().unwrap());
        let mut writer = ProllyNodes::new(Arc::clone(&regolith), engine_retry_options(5));
        let mut leaves = Vec::new();
        for n in 0..3 {
            let tree = Tree::build(&mut writer, DEFAULT_TARGET, std::iter::once(entry(n)))
                .await
                .unwrap();
            leaves.push(tree.root().unwrap());
        }
        publish(&mut writer, &leaves).await;
        // The last leaf in key order goes: the first page's leaf stays, so a
        // page that started over would scan it again.
        leaves.sort_by_key(node_key);
        publish(&mut writer, &leaves[..2]).await;
        let keys: Vec<_> = leaves.iter().map(node_key).collect();
        assert_eq!(node_keys(&regolith).await, keys);
        let resume = |key: &Vec<u8>| {
            let mut next = key.clone();
            next.push(0);
            Some(next)
        };
        // The first two pages skip their marked leaves; the third page's
        // transaction fails and runs again from the same place.
        let store = Arc::new(FailFirstWrite {
            inner: Arc::clone(&regolith),
            skip: AtomicUsize::new(0),
            failed: AtomicBool::new(false),
            stall: false,
        });

        let pages = Arc::new(SegQueue::new());
        let swept = Arc::new(regolith::sync::Event::new());
        let schedule = workers::spawn_background(None, "prolly-reclaim", {
            let (pages, swept) = (Arc::clone(&pages), Arc::clone(&swept));
            let store = Arc::clone(&store);
            move || async move {
                let _ = run_schedule(
                    crate::DynStore::from_arc(store),
                    Duration::from_millis(20),
                    1,
                    &mut |page| {
                        pages.push(page.next_start.clone());
                        if page.next_start.is_none() {
                            swept.set();
                        }
                    },
                )
                .await;
            }
        });
        workers::timeout(Duration::from_secs(2), swept.wait())
            .await
            .expect("the sweep reached the end of the node keys");
        let committed: Vec<_> = std::iter::from_fn(|| pages.pop()).collect();
        assert_eq!(
            committed,
            vec![resume(&keys[0]), resume(&keys[1]), resume(&keys[2]), None],
            "the page after the failure resumed where the failed one started"
        );
        assert_eq!(
            node_keys(&regolith).await,
            keys[..2],
            "the sweep deleted the leaf no root names"
        );
        assert!(
            store.failed.load(Ordering::SeqCst),
            "the first delete transaction failed once"
        );
        schedule.abort();
        workers::timeout(Duration::from_secs(2), schedule)
            .await
            .expect("the scheduled reclaim stopped")
            .unwrap();
    })
    .unwrap();
    pool.shutdown_blocking().unwrap();
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.schedule")]
#[mantra_macros::req_test("defra.prolly.reclaim.deletes_unreachable")]
fn the_scheduler_marks_again_for_each_sweep() {
    let pool = workers::Pool::start(workers::Config::unplaced(1)).unwrap();
    pool.submit_and_wait(workers::Target::Worker(0), || async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut writer = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let mut tree = Tree::build(&mut writer, DEFAULT_TARGET, (0..3).map(entry))
            .await
            .unwrap();
        publish(&mut writer, &[tree.root().unwrap()]).await;
        let first = Arc::new(regolith::sync::Event::new());
        let deleted = Arc::new(regolith::sync::Event::new());
        let schedule = workers::spawn_background(None, "prolly-reclaim", {
            let (store, first, deleted) =
                (Arc::clone(&store), Arc::clone(&first), Arc::clone(&deleted));
            move || async move {
                let _ = run_schedule(
                    crate::DynStore::from_arc(store),
                    Duration::from_millis(20),
                    1,
                    &mut |page| {
                        first.set();
                        if page.deleted > 0 {
                            deleted.set();
                        }
                    },
                )
                .await;
            }
        });
        workers::timeout(Duration::from_secs(2), first.wait())
            .await
            .expect("the first sweep marked and ran a page");
        // The first sweep marked the leaf this edit drops; only a later
        // sweep, marking again, can delete it.
        tree.remove(&mut writer, &entry(1).0).await.unwrap();
        publish(&mut writer, &[tree.root().unwrap()]).await;
        workers::timeout(Duration::from_secs(2), deleted.wait())
            .await
            .expect("a later sweep marked again and deleted the dropped leaf");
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
