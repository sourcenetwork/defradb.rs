//! What a transaction context registers to run if the transaction ends
//! without committing runs on every such end of a `transact_with_context`
//! attempt, not only when the attempt reaches the engine.

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use db::database::DB;
use db::Error;
use query::txn::TransactionContext;
use storage::corekv::OnAbort;
use storage::RegolithStore;

fn counting(ran: &Arc<AtomicUsize>) -> OnAbort {
    let ran = Arc::clone(ran);
    OnAbort::Sync(Box::new(move || {
        ran.fetch_add(1, Ordering::SeqCst);
    }))
}

/// A closure that fails ends its attempt without a commit.
#[test]
fn an_abort_callback_runs_when_the_attempt_fails() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let ran = Arc::new(AtomicUsize::new(0));
        let registered = Arc::clone(&ran);
        let outcome: Result<(), Error> = db
            .transact_with_context(move |context| {
                let ran = Arc::clone(&registered);
                Box::pin(async move {
                    context.on_abort(counting(&ran)).unwrap();
                    Err(Error::Other("refused".into()))
                })
            })
            .await;
        assert!(outcome.is_err());
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    })
    .unwrap();
}

/// An attempt whose future is dropped before it finishes ends without a
/// commit too.
#[test]
fn an_abort_callback_runs_when_the_attempt_is_dropped() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let ran = Arc::new(AtomicUsize::new(0));
        let registered = Arc::new(AtomicBool::new(false));
        let (callback_ran, callback_registered) = (Arc::clone(&ran), Arc::clone(&registered));
        let mut attempt = Box::pin(db.transact_with_context(move |context| {
            let ran = Arc::clone(&callback_ran);
            let registered = Arc::clone(&callback_registered);
            Box::pin(async move {
                context.on_abort(counting(&ran)).unwrap();
                registered.store(true, Ordering::SeqCst);
                std::future::pending::<Result<(), Error>>().await
            })
        }));
        let entered = std::future::poll_fn(|context| {
            assert!(attempt.as_mut().poll(context).is_pending());
            if registered.load(Ordering::SeqCst) {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        });
        workers::timeout(std::time::Duration::from_secs(5), entered)
            .await
            .expect("the attempt reached its work");
        assert_eq!(
            ran.load(Ordering::SeqCst),
            0,
            "the attempt is still running"
        );
        drop(attempt);
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    })
    .unwrap();
}

/// An attempt that commits runs none.
#[test]
fn an_abort_callback_does_not_run_when_the_attempt_commits() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let ran = Arc::new(AtomicUsize::new(0));
        let registered = Arc::clone(&ran);
        let outcome: Result<(), Error> = db
            .transact_with_context(move |context| {
                let ran = Arc::clone(&registered);
                Box::pin(async move {
                    context.on_abort(counting(&ran)).unwrap();
                    Ok(())
                })
            })
            .await;
        assert!(outcome.is_ok());
        assert_eq!(ran.load(Ordering::SeqCst), 0);
    })
    .unwrap();
}
