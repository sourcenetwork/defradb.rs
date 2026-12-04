use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use db::{DbTransactionRegistry, DB};
use query::txn::{txn_job, TransactionRegistry};
use storage::RegolithStore;

#[test]
#[mantra_macros::req_test("defra.txn.cooperative-requests")]
fn queued_requests_let_other_work_run_on_the_transaction_worker() {
    workers::block_on(async {
        const REQUESTS: usize = 64;
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let mut config = workers::Config::unplaced(1);
        config.inbox_batch = 2 * REQUESTS;
        config.run_batch = 2 * REQUESTS;
        let pool = workers::Pool::start(config).unwrap();
        let registry = DbTransactionRegistry::with_pool(db, pool.clone(), None);
        pool.submit(workers::Target::LeastLoaded, move || async move {
            let handle = registry.begin(true).await.unwrap();
            let completed = Arc::new(AtomicUsize::new(0));
            let (observed, observation) = regolith::sync::unbounded();
            let requests = (0..REQUESTS).map(|index| {
                let completed = completed.clone();
                let observed = observed.clone();
                registry.run(
                    &handle,
                    None,
                    txn_job(move |_| {
                        Box::pin(async move {
                            let previous = completed.fetch_add(1, Ordering::Relaxed);
                            if previous == 0 {
                                drop(
                                    workers::spawn_local(async move {
                                        observed
                                            .try_send(completed.load(Ordering::Relaxed))
                                            .unwrap();
                                    })
                                    .unwrap(),
                                );
                            }
                            (index, previous)
                        })
                    }),
                )
            });
            for result in futures::future::join_all(requests).await {
                let (index, previous) = result.unwrap();
                assert_eq!(index, previous);
            }
            let when_peer_ran = observation.recv_async().await.unwrap();
            assert!(
                (1..=16).contains(&when_peer_ran),
                "the peer did not run within the first budget turn: {when_peer_ran}"
            );
            registry.discard(&handle).await.unwrap();
        })
        .await
        .unwrap()
        .await
        .unwrap();
        pool.stop().await.unwrap();
    })
    .unwrap();
}
