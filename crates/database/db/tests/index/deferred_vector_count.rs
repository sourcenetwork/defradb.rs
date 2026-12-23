//! Counting a deferred vector index's pending set: in pages that yield
//! between them, so a long backlog does not hold its worker, and exactly.

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use db::index::vector::pending::{
    count_pending, count_pending_up_to, put_pending, PendingEntry, PendingOp, COUNT_PAGE,
};
use db::index::vector::store::{MemoryNodeStore, NodeId};

async fn store_with(entries: u64) -> MemoryNodeStore {
    let mut store = MemoryNodeStore::new();
    for id in 1..=entries {
        let entry = PendingEntry {
            id: NodeId(id),
            op: PendingOp::Upsert,
            vector: vec![1.0, 0.0, 0.0],
        };
        put_pending(&mut store, &entry).await.unwrap();
    }
    store
}

/// Polls `future` to completion, returning its output and how many times it
/// yielded on the way.
fn run_counting_yields<F>(future: F) -> (F::Output, usize)
where
    F: Future,
{
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    let mut yields = 0;
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return (output, yields),
            Poll::Pending => yields += 1,
        }
    }
}

#[test]
fn a_count_past_one_page_is_exact() {
    workers::block_on(async {
        for entries in [
            0,
            1,
            COUNT_PAGE - 1,
            COUNT_PAGE,
            COUNT_PAGE + 1,
            3 * COUNT_PAGE + 7,
        ] {
            let store = store_with(entries).await;
            assert_eq!(count_pending(&store).await.unwrap(), entries, "{entries}");
            for cap in [1, COUNT_PAGE, COUNT_PAGE + 2] {
                assert_eq!(
                    count_pending_up_to(&store, cap).await.unwrap(),
                    entries.min(cap),
                    "{entries} capped at {cap}"
                );
            }
        }
    })
    .unwrap();
}

#[test]
fn a_long_count_yields_between_pages() {
    let store = workers::block_on(store_with(3 * COUNT_PAGE + 7)).unwrap();
    let (count, yields) = run_counting_yields(count_pending(&store));
    assert_eq!(count.unwrap(), 3 * COUNT_PAGE + 7);
    assert_eq!(yields, 3, "one yield after each full page");

    let short = workers::block_on(store_with(COUNT_PAGE - 1)).unwrap();
    let (count, yields) = run_counting_yields(count_pending(&short));
    assert_eq!(count.unwrap(), COUNT_PAGE - 1);
    assert_eq!(yields, 0, "a count within one page does not yield");
}
