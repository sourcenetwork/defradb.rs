//! A commit's abort callbacks while regolith has the transaction.
//!
//! From the moment a transaction enters regolith's commit, its owner no
//! longer knows how it ends: an owner dropped mid-commit leaves a commit
//! that can still land, so its abort callbacks can neither run nor be let go
//! of there. regolith runs exactly one of a transaction's `on_commit` and
//! `on_abort` callbacks, whatever ends it, dropping the commit's ticket or
//! its queue included. [`AbortWatch::bind`] registers both to record that
//! outcome, and only the outcome decides:
//!
//! - the owner learned it: [`AbortWatch::committed`] lets the callbacks go,
//!   [`AbortWatch::failed`] awaits them;
//! - the owner was dropped after it: the drop does the same, spawning the
//!   async ones;
//! - the owner was dropped before it: a detached task waits for the outcome
//!   and does the same.
//!
//! Only the outcome crosses into regolith's callbacks, which are `Send` on
//! every target and must not block or re-enter the database; the abort
//! callbacks may do either and are not `Send` in the browser.
//!
//! The protocol is `proofs/tla/TxnAbortCallbacks.tla`. A transaction that
//! registered no abort callback binds nothing and pays nothing.

use std::sync::Arc;

use regolith::sync::{Event, OnceCell};
use regolith::Transaction;

use crate::corekv::callbacks::spawn_detached;
use crate::corekv::Aborted;

/// How regolith ended the transaction.
#[derive(Default)]
struct Outcome {
    committed: OnceCell<bool>,
    decided: Event,
}

impl Outcome {
    fn decide(&self, committed: bool) {
        let _ = self.committed.set(committed);
        self.decided.set();
    }
}

/// The abort callbacks of a transaction regolith is about to commit.
pub(super) struct AbortWatch {
    outcome: Arc<Outcome>,
    aborted: Option<Aborted>,
    /// The detached task holds it: a drop has no later holder to leave the
    /// callbacks to.
    detached: bool,
}

impl AbortWatch {
    /// Watches how `txn`, which regolith commits next, ends.
    pub(super) fn bind(txn: &mut Transaction, aborted: Aborted) -> Option<Self> {
        if aborted.is_empty() {
            return None;
        }
        let outcome = Arc::new(Outcome::default());
        let told = Arc::clone(&outcome);
        txn.on_commit(move |_| told.decide(true));
        let told = Arc::clone(&outcome);
        txn.on_abort(move |_| told.decide(false));
        Some(Self {
            outcome,
            aborted: Some(aborted),
            detached: false,
        })
    }

    /// The commit is durable: no abort callback runs.
    pub(super) fn committed(mut self) {
        if let Some(aborted) = self.aborted.take() {
            aborted.forget();
        }
    }

    /// The commit failed: its abort callbacks run.
    pub(super) async fn failed(mut self) {
        if let Some(aborted) = self.aborted.take() {
            aborted.run().await;
        }
    }

    /// What the detached task runs once the owner is gone.
    async fn settle(mut self) {
        self.outcome.decided.wait().await;
        if self.outcome.committed.get() == Some(&false) {
            if let Some(aborted) = self.aborted.take() {
                aborted.run().await;
            }
        }
    }
}

impl Drop for AbortWatch {
    fn drop(&mut self) {
        let Some(aborted) = self.aborted.take() else {
            return;
        };
        match self.outcome.committed.get() {
            Some(true) => aborted.forget(),
            Some(false) => aborted.run_now(),
            None if self.detached => {
                // Only a pool that shut down before the engine finished a
                // commit gets here. The commit may still land, and running
                // these after one is the worse mistake.
                tracing::error!("abort callbacks did not run: no task could wait for the commit");
                aborted.forget();
            }
            None => spawn_detached(
                Self {
                    outcome: Arc::clone(&self.outcome),
                    aborted: Some(aborted),
                    detached: true,
                }
                .settle(),
            ),
        }
    }
}

#[cfg(test)]
mod abort_watch_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use regolith::{OptimisticTransactionDb, Options, TxnOptions};

    use super::*;
    use crate::corekv::{OnAbort, TxnCallbacks};

    /// What the abort callbacks of a test did.
    #[derive(Clone, Default)]
    struct Ran {
        count: Arc<AtomicUsize>,
        done: Arc<Event>,
    }

    impl Ran {
        /// An async abort callback and a sync one, which runs after it.
        fn aborted(&self) -> Aborted {
            let mut callbacks = TxnCallbacks::default();
            let ran = self.clone();
            callbacks.on_abort(OnAbort::Sync(Box::new(move || {
                ran.count.fetch_add(1, Ordering::SeqCst);
                ran.done.set();
            })));
            let ran = self.clone();
            callbacks.on_abort(OnAbort::Async(Box::new(move || {
                Box::pin(async move {
                    ran.count.fetch_add(10, Ordering::SeqCst);
                })
            })));
            callbacks.into_ends().1
        }

        fn count(&self) -> usize {
            self.count.load(Ordering::SeqCst)
        }
    }

    fn database() -> OptimisticTransactionDb {
        OptimisticTransactionDb::open("abort-watch", Options::memory()).unwrap()
    }

    fn writing(db: &OptimisticTransactionDb) -> Transaction {
        let txn = db.begin(&TxnOptions::new());
        txn.put(b"key", b"value").unwrap();
        txn
    }

    /// An owner dropped mid-commit does not know the outcome: nothing runs
    /// until regolith says the commit failed, and then everything does.
    #[test]
    fn an_owner_dropped_before_a_commit_fails_leaves_its_callbacks_to_run() {
        crate::backends::test_suite::on_workers(|| async {
            let (db, ran) = (database(), Ran::default());
            let mut txn = writing(&db);
            let watch = AbortWatch::bind(&mut txn, ran.aborted()).unwrap();
            drop(watch);
            workers::yield_now().await;
            assert_eq!(ran.count(), 0, "the commit may still land");
            txn.rollback();
            workers::timeout(Duration::from_secs(5), ran.done.wait())
                .await
                .unwrap();
            assert_eq!(ran.count(), 11);
        });
    }

    /// The same owner, and the commit lands: its callbacks never run. The
    /// commit is watched by a second watch, dropped with it, whose
    /// transaction fails after: once that one ran, the first had its turn.
    #[test]
    fn an_owner_dropped_before_a_commit_lands_runs_no_abort_callback() {
        crate::backends::test_suite::on_workers(|| async {
            let (db, landed, failed) = (database(), Ran::default(), Ran::default());
            let mut first = writing(&db);
            drop(AbortWatch::bind(&mut first, landed.aborted()).unwrap());
            let mut second = writing(&db);
            drop(AbortWatch::bind(&mut second, failed.aborted()).unwrap());
            first.commit().unwrap();
            second.rollback();
            workers::timeout(Duration::from_secs(5), failed.done.wait())
                .await
                .unwrap();
            assert_eq!(landed.count(), 0);
        });
    }

    /// An owner dropped after the outcome acts on it there and then.
    #[test]
    fn an_owner_dropped_after_the_outcome_acts_on_it() {
        crate::backends::test_suite::on_workers(|| async {
            let (db, landed, failed) = (database(), Ran::default(), Ran::default());
            let mut txn = writing(&db);
            let watch = AbortWatch::bind(&mut txn, landed.aborted()).unwrap();
            txn.commit().unwrap();
            drop(watch);
            let mut txn = writing(&db);
            let watch = AbortWatch::bind(&mut txn, failed.aborted()).unwrap();
            txn.rollback();
            drop(watch);
            assert!(failed.done.is_set(), "the sync callback ran in the drop");
            assert_eq!(landed.count(), 0);
        });
    }

    #[test]
    fn a_transaction_with_no_abort_callback_binds_nothing() {
        let db = database();
        let mut txn = writing(&db);
        assert!(AbortWatch::bind(&mut txn, Aborted::default()).is_none());
        txn.commit().unwrap();
    }
}
