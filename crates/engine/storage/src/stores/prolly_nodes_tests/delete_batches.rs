//! A page with nothing to delete runs no delete transaction: it skips the
//! validated root scan, so no publication can make it run again.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use prolly::Tree;

use super::{
    all_roots, entry, mark, node_keys, publish, LiveRoots, LiveRootsFuture, ProllyNodes,
    NODES_PER_SWEEP,
};
use crate::backends::RegolithStore;
use crate::corekv::{engine_retry_options, RetryAttemptIO};

/// Chunks this small give a 2,000-entry tree hundreds of nodes.
const TARGET: std::num::NonZeroU32 = std::num::NonZeroU32::new(4).unwrap();

/// Every tree's stored roots, counting the delete transactions that read them.
#[derive(Default)]
struct CountedRoots {
    reads: AtomicUsize,
}

impl LiveRoots for CountedRoots {
    fn read<'txn>(&'txn self, io: &'txn dyn RetryAttemptIO) -> LiveRootsFuture<'txn> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(all_roots(io, true))
    }
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.under_publication")]
fn a_page_whose_nodes_are_all_marked_runs_no_transaction() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut regolith = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let tree = Tree::build(&mut regolith, TARGET, (0..2_000).map(entry))
            .await
            .unwrap();
        publish(&mut regolith, &[tree.root().unwrap()]).await;
        let mut marks = mark(&store).await;
        let roots = Arc::new(CountedRoots::default());
        let report = ProllyNodes::reclaim_with_roots(
            &*store,
            Arc::clone(&roots),
            &mut marks,
            None,
            NODES_PER_SWEEP,
        )
        .await
        .unwrap();
        assert_eq!((report.transactions, report.deleted), (0, 0), "{report:?}");
        assert_eq!(roots.reads.load(Ordering::SeqCst), 0, "{report:?}");
        assert_eq!(report.scanned, node_keys(&store).await.len());
    })
    .unwrap()
}
