//! A commit's post-commit work, and what failed of it after the commit was
//! durable.
//!
//! What a transaction or a retry attempt registered ([`TxnCallbacks`]) is
//! bound to the commit-receipt stream before regolith commits it
//! ([`PostCommit::bind`]), and runs once the outcome is known: the commit
//! callbacks after a commit, the abort callbacks after a failed one.
//!
//! A durable commit's outcome stands. A hook that fails, panics or is
//! cancelled, an event that panics, and a regolith callback that panics
//! after its outcome are each reported here, as one warn line and one count
//! of `defradb.storage.events` by kind, and never turned into a failed write
//! or raised in another caller.

use std::sync::Arc;

use telemetry::StorageEvent;

use super::abort_watch::AbortWatch;
use super::event_order::{Binding, EventOrder};
use crate::corekv::{CommitHook, Committed, Ended, TxnCallbacks};

/// What one commit registered for after its outcome: its events and hooks,
/// bound to the stream, its abort callbacks, bound to the outcome, and its
/// other callbacks. Dropped before its owner learned the outcome, it still
/// sends the events of a commit that landed and runs the abort callbacks of
/// one that did not.
pub(super) struct PostCommit {
    binding: Option<Binding>,
    hooks: Vec<CommitHook>,
    committed: Ended,
    aborted: Option<AbortWatch>,
}

impl PostCommit {
    /// Binds the ordered work and the abort callbacks of `callbacks` to
    /// `txn`, which regolith commits next.
    pub(super) fn bind(
        order: &Arc<EventOrder>,
        txn: &mut regolith::Transaction,
        callbacks: TxnCallbacks,
    ) -> Self {
        let (
            Committed {
                events,
                hooks,
                then,
            },
            aborted,
        ) = callbacks.into_ends();
        let binding = (!events.is_empty() || !hooks.is_empty())
            .then(|| order.bind(txn, events, !hooks.is_empty()));
        Self {
            binding,
            hooks,
            committed: then,
            aborted: AbortWatch::bind(txn, aborted),
        }
    }

    /// The commit is durable: its hooks run (a failure is reported, never
    /// returned), its events go out in receipt order, and its other commit
    /// callbacks run.
    pub(super) async fn committed(self) {
        if let Some(aborted) = self.aborted {
            aborted.committed();
        }
        let running = self.binding.and_then(|binding| binding.hand_over(true));
        if let Some(running) = running {
            for hook in self.hooks {
                run_hook(hook()).await;
            }
            running.done();
        }
        self.committed.run().await;
    }

    /// The commit failed: nothing it registered for after a commit runs, and
    /// its abort callbacks do.
    pub(super) async fn failed(self) {
        if let Some(binding) = self.binding {
            binding.hand_over(false);
        }
        if let Some(aborted) = self.aborted {
            aborted.failed().await;
        }
    }
}

pub(super) fn report(kind: StorageEvent, detail: &dyn std::fmt::Display) {
    tracing::warn!(
        kind = kind.label(),
        %detail,
        "Post-commit work failed after its commit was durable; the commit stands"
    );
    telemetry::record_storage_event(kind, 0);
}

/// Runs one hook to its end. A failure or a panic in it is reported, never
/// returned: its commit is durable by now.
pub(super) async fn run_hook<F>(hook: F)
where
    F: std::future::Future<Output = Result<(), String>>,
{
    #[cfg(not(target_arch = "wasm32"))]
    let outcome = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(hook)).await;
    // A browser build aborts on a panic, so there is nothing to catch.
    #[cfg(target_arch = "wasm32")]
    let outcome: Result<Result<(), String>, Box<dyn std::any::Any + Send>> = Ok(hook.await);
    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(error)) => report(StorageEvent::PostCommitHookFailed, &error),
        Err(panic) => report(
            StorageEvent::PostCommitHookPanicked,
            &super::event_order::panic_message(panic.as_ref()),
        ),
    }
}

#[cfg(test)]
mod post_commit_tests {
    use std::future::Future;
    use std::sync::Arc;

    use crate::backends::RegolithStore;
    use crate::corekv::{
        AppendLog, CommitHook, OnCommit, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue,
        RetryOptions, RetryTxn, Store, TxnCallback, TxnCallbacks, Writer,
    };
    use regolith::sync::{Atom, Event as Signal};
    use telemetry::StorageEvent;

    /// What the ordered events of a test saw, in dispatch order.
    #[derive(Clone, Default)]
    struct Out(Arc<Atom<Vec<u64>>>);

    impl Out {
        fn push(&self, value: u64) {
            self.0.rcu(|values| {
                let mut next = values.clone();
                next.push(value);
                next
            });
        }

        fn event(&self, value: u64) -> TxnCallback {
            let out = self.clone();
            Box::new(move || out.push(value))
        }

        fn get(&self) -> Vec<u64> {
            self.0.load().clone()
        }
    }

    fn failing_hook() -> CommitHook {
        Box::new(|| Box::pin(async { Err("the registration was refused".to_string()) }))
    }

    async fn read(store: &RegolithStore, key: &[u8]) -> Option<Vec<u8>> {
        let txn = store.new_txn(true).await.unwrap();
        let value = txn.get(key).await.unwrap().map(|value| value.to_vec());
        txn.discard();
        value
    }

    #[test]
    fn a_failed_hook_after_a_durable_commit_is_reported_and_the_commit_stands() {
        crate::backends::test_suite::on_workers(|| async {
            let store = RegolithStore::in_memory().unwrap();
            let out = Out::default();
            let before = telemetry::storage_event_count(StorageEvent::PostCommitHookFailed);
            let mut txn = store.new_txn(false).await.unwrap();
            txn.set(b"doc", b"v").await.unwrap();
            txn.on_commit(OnCommit::OrderedAsync(failing_hook()))
                .unwrap();
            txn.on_commit(OnCommit::Ordered(out.event(1))).unwrap();
            txn.commit().await.unwrap();
            assert_eq!(out.get(), vec![1]);
            assert!(telemetry::storage_event_count(StorageEvent::PostCommitHookFailed) > before);
            assert_eq!(read(&store, b"doc").await.as_deref(), Some(&b"v"[..]));
        });
    }

    /// An attempt that writes `key` (when given) and registers `events`, and
    /// a hook that fails when `failing`.
    struct EventfulAttempt {
        key: Option<&'static [u8]>,
        out: Out,
        events: Vec<u64>,
        failing: bool,
    }

    impl RetryAttemptFn for EventfulAttempt {
        fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
            Box::pin(async move {
                let mut io = retry.begin_attempt_io()?;
                if let Some(key) = self.key {
                    io.set(key, b"v").await?;
                }
                let mut callbacks = TxnCallbacks::default();
                if self.failing {
                    callbacks.on_commit(OnCommit::OrderedAsync(Box::new(|| {
                        Box::pin(async { Err("the registration was refused".to_string()) })
                    })))?;
                }
                for value in &self.events {
                    callbacks.on_commit(OnCommit::Ordered(self.out.event(*value)))?;
                }
                retry.finish_attempt_io(io, callbacks)?;
                Ok(Box::new(()) as RetryAttemptValue)
            })
        }
    }

    #[test]
    fn a_failed_hook_after_a_durable_retry_commit_is_reported_and_the_commit_stands() {
        crate::backends::test_suite::on_workers(|| async {
            let store = RegolithStore::in_memory().unwrap();
            let out = Out::default();
            let before = telemetry::storage_event_count(StorageEvent::PostCommitHookFailed);
            let attempt = EventfulAttempt {
                key: Some(b"doc"),
                out: out.clone(),
                events: vec![2],
                failing: true,
            };
            store
                .transact_retry(RetryOptions::new(2), Box::new(attempt))
                .await
                .unwrap();
            assert_eq!(out.get(), vec![2]);
            assert!(telemetry::storage_event_count(StorageEvent::PostCommitHookFailed) > before);
            assert_eq!(read(&store, b"doc").await.as_deref(), Some(&b"v"[..]));
        });
    }

    #[test]
    fn an_eventful_transaction_that_writes_nothing_dispatches_its_events() {
        crate::backends::test_suite::on_workers(|| async {
            let store = RegolithStore::in_memory().unwrap();
            let out = Out::default();
            let mut txn = store.new_txn(false).await.unwrap();
            assert!(txn.get(b"absent").await.unwrap().is_none());
            txn.on_commit(OnCommit::Ordered(out.event(1))).unwrap();
            txn.commit().await.unwrap();
            let attempt = EventfulAttempt {
                key: None,
                out: out.clone(),
                events: vec![2],
                failing: false,
            };
            store
                .transact_retry(RetryOptions::new(1), Box::new(attempt))
                .await
                .unwrap();
            assert_eq!(out.get(), vec![1, 2]);
        });
    }

    #[test]
    fn an_eventful_transaction_that_only_appends_dispatches_its_events() {
        crate::backends::test_suite::on_workers(|| async {
            let store = RegolithStore::in_memory().unwrap();
            let out = Out::default();
            let log = AppendLog::new(b"s/arrival/c1/head".to_vec(), b"s/arrival/c1/row/".to_vec());
            for value in [1, 2] {
                // The second append names a once key that already holds a
                // position, so regolith appends nothing for it.
                let mut txn = store.new_txn(false).await.unwrap();
                txn.append(&log, b"doc-1", Some(b"s/arrival/c1/doc/doc-1"))
                    .await
                    .unwrap();
                txn.on_commit(OnCommit::Ordered(out.event(value))).unwrap();
                txn.commit().await.unwrap();
            }
            assert_eq!(out.get(), vec![1, 2]);
        });
    }

    /// An attempt that writes and whose hook holds the stream until
    /// `release` is set.
    struct HoldingAttempt {
        entered: Arc<Signal>,
        release: Arc<Signal>,
    }

    impl RetryAttemptFn for HoldingAttempt {
        fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
            Box::pin(async move {
                let mut io = retry.begin_attempt_io()?;
                io.set(b"held", b"v").await?;
                let mut callbacks = TxnCallbacks::default();
                let entered = Arc::clone(&self.entered);
                let release = Arc::clone(&self.release);
                callbacks.on_commit(OnCommit::OrderedAsync(Box::new(move || {
                    Box::pin(async move {
                        entered.set();
                        release.wait().await;
                        Ok(())
                    })
                })))?;
                retry.finish_attempt_io(io, callbacks)?;
                Ok(Box::new(()) as RetryAttemptValue)
            })
        }
    }

    /// A post-commit hook that says it started, waits for `release`, and
    /// says it ended.
    #[derive(Clone, Default)]
    struct Gate {
        entered: Arc<Signal>,
        release: Arc<Signal>,
        ended: Arc<Signal>,
    }

    impl Gate {
        fn hook(&self) -> OnCommit {
            let gate = self.clone();
            OnCommit::OrderedAsync(Box::new(move || {
                Box::pin(async move {
                    gate.entered.set();
                    gate.release.wait().await;
                    gate.ended.set();
                    Ok(())
                })
            }))
        }

        /// Runs `job` as a member of a stop group, stops the group once the
        /// hook started, then lets the hook go on.
        async fn stopped_in_its_hook<F>(&self, job: F) -> Option<F::Output>
        where
            F: Future,
        {
            let group = workers::StopGroup::new();
            let stop = async {
                self.entered.wait().await;
                group.stop();
                self.release.set();
            };
            futures::join!(group.member().run(job), stop).0
        }
    }

    /// Writes `fenced` and registers the gate's hook.
    struct GatedAttempt(Gate);

    impl RetryAttemptFn for GatedAttempt {
        fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
            Box::pin(async move {
                let mut io = retry.begin_attempt_io()?;
                io.set(b"fenced", b"v").await?;
                let mut callbacks = TxnCallbacks::default();
                callbacks.on_commit(self.0.hook())?;
                retry.finish_attempt_io(io, callbacks)?;
                Ok(Box::new(()) as RetryAttemptValue)
            })
        }
    }

    /// A stop of the job a retry commit runs in, taken while the commit's
    /// post-commit work runs, waits for that work to end: a replay would
    /// find the write merged and never run it again.
    #[test]
    fn a_stop_waits_for_a_durable_retry_commits_post_commit_work() {
        crate::backends::test_suite::on_workers(|| async {
            let store = RegolithStore::in_memory().unwrap();
            let gate = Gate::default();
            let outcome = gate
                .stopped_in_its_hook(
                    store
                        .transact_retry(RetryOptions::new(2), Box::new(GatedAttempt(gate.clone()))),
                )
                .await;
            assert!(
                gate.ended.is_set(),
                "the stop cut the durable commit's post-commit work off"
            );
            assert!(
                outcome.is_none_or(|outcome| outcome.is_ok()),
                "the commit stands"
            );
            assert_eq!(read(&store, b"fenced").await.as_deref(), Some(&b"v"[..]));
        });
    }

    /// The same for a transaction its caller commits.
    #[test]
    fn a_stop_waits_for_a_durable_commits_post_commit_work() {
        crate::backends::test_suite::on_workers(|| async {
            let store = RegolithStore::in_memory().unwrap();
            let gate = Gate::default();
            let outcome = gate
                .stopped_in_its_hook(async {
                    let mut txn = store.new_txn(false).await?;
                    txn.set(b"fenced", b"v").await?;
                    txn.on_commit(gate.hook())?;
                    txn.commit().await
                })
                .await;
            assert!(
                gate.ended.is_set(),
                "the stop cut the durable commit's post-commit work off"
            );
            assert!(
                outcome.is_none_or(|outcome| outcome.is_ok()),
                "the commit stands"
            );
            assert_eq!(read(&store, b"fenced").await.as_deref(), Some(&b"v"[..]));
        });
    }

    /// An abort of background work (a sweep) taken while a retry commit's
    /// post-commit work runs waits for that work to end, as a stop group's
    /// stop does.
    #[test]
    fn an_abort_waits_for_a_durable_retry_commits_post_commit_work() {
        crate::backends::test_suite::on_workers(|| async {
            let store = RegolithStore::in_memory().unwrap();
            let gate = Gate::default();
            let (sweeper, swept) = (store.clone(), gate.clone());
            let sweep = workers::spawn_background(None, "test::sweep", move || async move {
                let _ = sweeper
                    .transact_retry(RetryOptions::new(2), Box::new(GatedAttempt(swept)))
                    .await;
            });
            workers::timeout(std::time::Duration::from_secs(5), gate.entered.wait())
                .await
                .expect("the commit's post-commit work started");
            sweep.abort();
            gate.release.set();
            workers::timeout(std::time::Duration::from_secs(5), sweep)
                .await
                .expect("the aborted sweep ended")
                .expect("the sweep ended on its worker");
            assert!(
                gate.ended.is_set(),
                "the abort cut the durable commit's post-commit work off"
            );
            assert_eq!(read(&store, b"fenced").await.as_deref(), Some(&b"v"[..]));
        });
    }

    /// A commit's panicking event goes out while another commit's thread
    /// drains the stream; that thread must not panic.
    #[test]
    fn a_panicking_event_does_not_reach_the_commit_that_drains_it() {
        crate::backends::test_suite::on_workers(|| async {
            let store = RegolithStore::in_memory().unwrap();
            let before = telemetry::storage_event_count(StorageEvent::PostCommitEventPanicked);
            let entered = Arc::new(Signal::new());
            let release = Arc::new(Signal::new());
            let attempt = HoldingAttempt {
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
            };
            let holder = store.clone();
            let held = workers::spawn(None, "test", move || async move {
                holder
                    .transact_retry(RetryOptions::new(1), Box::new(attempt))
                    .await
                    .map(|_| ())
            })
            .unwrap();
            workers::timeout(std::time::Duration::from_secs(5), entered.wait())
                .await
                .unwrap();

            let mut txn = store.new_txn(false).await.unwrap();
            txn.set(b"doc", b"v").await.unwrap();
            txn.on_commit(OnCommit::Ordered(Box::new(|| {
                panic!("a subscriber panicked")
            })))
            .unwrap();
            txn.commit().await.unwrap();

            release.set();
            held.await.unwrap().unwrap();
            assert!(telemetry::storage_event_count(StorageEvent::PostCommitEventPanicked) > before);
        });
    }
}
