//! The abort callbacks of a commit whose caller goes away, or that the store
//! refuses to take back, through the store itself.

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use storage::backends::regolith::{RegolithStore, RegolithStoreOptions};
use storage::backends::test_suite::on_workers;
use storage::corekv::{
    OnAbort, Reader, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryOptions, RetryTxn,
    Store, TxnCallbacks,
};
use storage::testing::{Fault, FaultEnv};

const KEY: &[u8] = b"watched";

/// Writes [`KEY`], registers one abort callback, and says when its own part
/// is over: from then on only the commit is left.
struct Watched {
    aborted: Arc<AtomicUsize>,
    handed_over: Arc<AtomicBool>,
}

impl RetryAttemptFn for Watched {
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let mut io = retry.begin_attempt_io()?;
            io.set(KEY, b"value").await?;
            let mut callbacks = TxnCallbacks::default();
            let aborted = Arc::clone(&self.aborted);
            callbacks.on_abort(OnAbort::Sync(Box::new(move || {
                aborted.fetch_add(1, Ordering::SeqCst);
            })));
            retry.finish_attempt_io(io, callbacks)?;
            self.handed_over.store(true, Ordering::SeqCst);
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

/// Drops the commit the moment it has been pending `polls` times, then waits
/// for its one outcome: the key is there or the abort callback ran. Returns
/// whether the cut fell while the engine had the commit, or `None` when the
/// commit finished first.
async fn cut_after(polls: usize, failing: bool) -> Option<bool> {
    let dir = tempfile::tempdir().unwrap();
    let env = Arc::new(FaultEnv::default());
    let mut options = RegolithStoreOptions::default();
    options.engine = regolith::Options::embedded()
        .env(env.clone())
        .durability(regolith::DurabilityMode::Immediate)
        .max_background_compactions(0);
    let store = RegolithStore::open_with_options(dir.path(), options).unwrap();
    if failing {
        env.arm(Fault::Io);
    }
    let (aborted, handed_over) = (Arc::<AtomicUsize>::default(), Arc::<AtomicBool>::default());
    let attempt = Watched {
        aborted: Arc::clone(&aborted),
        handed_over: Arc::clone(&handed_over),
    };
    let mut commit = Box::pin(store.transact_retry(RetryOptions::new(1), Box::new(attempt)));
    let mut left = polls;
    let finished = std::future::poll_fn(|context| {
        if commit.as_mut().poll(context).is_ready() {
            return Poll::Ready(true);
        }
        left -= 1;
        if left == 0 {
            return Poll::Ready(false);
        }
        Poll::Pending
    })
    .await;
    drop(commit);
    if !handed_over.load(Ordering::SeqCst) {
        // Cut before the attempt registered anything.
        return Some(false);
    }

    let landed = workers::timeout(Duration::from_secs(10), async {
        loop {
            if aborted.load(Ordering::SeqCst) > 0 {
                return false;
            }
            let reader = store.new_txn(true).await.unwrap();
            if reader.get(KEY).await.unwrap().is_some() {
                return true;
            }
            drop(reader);
            workers::yield_now().await;
        }
    })
    .await
    .expect("the transaction ended, one way or the other");
    // Give a callback that must not run every chance to.
    for _ in 0..64 {
        workers::yield_now().await;
    }
    assert_eq!(
        aborted.load(Ordering::SeqCst),
        usize::from(!landed),
        "cut after {polls} polls, landed: {landed}"
    );
    assert!(!(failing && landed), "no commit lands on a failing device");
    // A callback that ran while the commit was still open to land is only
    // found out once it does. Commits land in order, so one more settles it;
    // on the failing device that one fails too.
    let mut after = store.new_txn(false).await.unwrap();
    after.set(b"after", b"value").await.unwrap();
    assert_eq!(after.commit().await.is_err(), failing);
    let reader = store.new_txn(true).await.unwrap();
    assert_eq!(
        reader.get(KEY).await.unwrap().is_some(),
        landed,
        "cut after {polls} polls: the commit landed after its abort callback ran"
    );
    drop(reader);
    (!finished).then_some(true)
}

/// Cuts a commit the first time it is pending, the second, and so on until it
/// finishes, and asks that some cut fell inside the engine's part.
async fn cut_everywhere(failing: bool) {
    let mut cut_mid_commit = false;
    for polls in 1..10_000 {
        match cut_after(polls, failing).await {
            Some(mid_commit) => cut_mid_commit |= mid_commit,
            None => {
                assert!(
                    cut_mid_commit,
                    "no cut fell between the work and the outcome"
                );
                return;
            }
        }
    }
    panic!("the commit never finished");
}

/// Wherever a commit's caller goes away, the abort callback runs if the
/// commit did not land and does not if it did.
#[test]
fn a_commit_cut_anywhere_runs_its_abort_callback_unless_it_landed() {
    on_workers(|| cut_everywhere(false));
}

/// The same on a device that fails every sync: no cut loses the callback.
#[test]
fn a_failing_commit_cut_anywhere_runs_its_abort_callback_once() {
    on_workers(|| cut_everywhere(true));
}

/// Hands its transaction back with an iterator still open, which the store
/// refuses.
struct KeepsAnIterator {
    aborted: Arc<AtomicUsize>,
    kept: Option<Box<dyn storage::corekv::Iterator>>,
}

impl RetryAttemptFn for KeepsAnIterator {
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let io = retry.begin_attempt_io()?;
            self.kept = Some(io.iterator(Default::default()).await?);
            let mut callbacks = TxnCallbacks::default();
            let aborted = Arc::clone(&self.aborted);
            callbacks.on_abort(OnAbort::Sync(Box::new(move || {
                aborted.fetch_add(1, Ordering::SeqCst);
            })));
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

#[test]
fn an_attempt_the_store_refuses_to_take_back_runs_its_abort_callback() {
    on_workers(|| async {
        let store = RegolithStore::in_memory().unwrap();
        let aborted = Arc::<AtomicUsize>::default();
        let attempt = KeepsAnIterator {
            aborted: Arc::clone(&aborted),
            kept: None,
        };
        assert!(store
            .transact_retry(RetryOptions::new(1), Box::new(attempt))
            .await
            .is_err());
        assert_eq!(aborted.load(Ordering::SeqCst), 1);
    });
}
