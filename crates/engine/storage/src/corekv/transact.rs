//! Running an attempt as one engine transaction, the one way every caller
//! does it.
//!
//! [`transact`] hands an attempt to [`Store::transact_retry`], which re-runs
//! it after a conflict under the caller's [`RetryOptions`] and commits the run
//! that wins, and returns that run's value as the caller's own type. A caller
//! that reports its retries as a layer of its own names the layer: its
//! re-runs, its retried sequences that commit and those that run out of
//! budget are counted there, on top of the engine's own count.
//!
//! ```ignore
//! let added: usize = transact(&store, retry, None, Box::new(attempt)).await?;
//! ```

use std::any::{Any, TypeId};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use telemetry::RetryLayer;

use super::{
    Error, RetryAttempt, RetryAttemptError, RetryAttemptFn, RetryAttemptFuture, RetryOptions,
    RetryTxn, Store,
};

/// Runs `attempt` as one engine transaction of `store` and returns the value
/// of the run that committed. Only a commit conflict re-runs it; an error the
/// attempt returns ends the transaction with that error.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "dyn-compatible extension forwards the caller's typed abort unchanged; storage failures stay typed"
    )
)]
pub async fn transact<S, T>(
    store: &S,
    options: RetryOptions,
    layer: Option<RetryLayer>,
    attempt: RetryAttempt,
) -> Result<T, RetryAttemptError>
where
    S: Store + ?Sized,
    T: Any,
{
    let counting = layer.map(|layer| (layer, Arc::new(AtomicBool::new(false))));
    let checked = Checked {
        inner: attempt,
        expected: TypeId::of::<T>(),
        counting: counting.clone(),
    };
    let outcome = store.transact_retry(options, Box::new(checked)).await;
    if let Some((layer, retried)) = counting {
        match &outcome {
            Err(RetryAttemptError::Exhausted(_)) => telemetry::record_retry_exhaustion(layer),
            Ok(_) if retried.load(Ordering::Relaxed) => telemetry::record_retry_success(layer),
            _ => {}
        }
    }
    outcome?
        .downcast::<T>()
        .map(|value| *value)
        .map_err(|_| wrong_type())
}

fn wrong_type() -> RetryAttemptError {
    RetryAttemptError::Storage(Error::Other(
        "a transaction attempt returned a value of another type".into(),
    ))
}

/// Check the erased result while the engine can still abort the attempt.
struct Checked {
    inner: RetryAttempt,
    expected: TypeId,
    counting: Option<(RetryLayer, Arc<AtomicBool>)>,
}

impl RetryAttemptFn for Checked {
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        if let Some((layer, retried)) = &self.counting {
            if txn.previous_conflict().is_some() {
                telemetry::record_retry_attempt(*layer);
                retried.store(true, Ordering::Relaxed);
            }
        }
        Box::pin(async move {
            let value = self.inner.run(txn).await?;
            if value.as_ref().type_id() != self.expected {
                return Err(wrong_type());
            }
            Ok(value)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::RegolithStore;
    use crate::corekv::{engine_retry_options, OnCommit, RetryAttemptValue, TxnCallbacks};
    use std::sync::atomic::AtomicUsize;

    /// Writes `key`; its first run loses to a write of the key it read.
    struct LosesOnce {
        store: Arc<RegolithStore>,
        runs: Arc<AtomicUsize>,
    }

    impl RetryAttemptFn for LosesOnce {
        fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
            Box::pin(async move {
                let _ = txn.get(b"transact-key").await?;
                txn.set(b"transact-key", b"mine").await?;
                if self.runs.fetch_add(1, Ordering::SeqCst) == 0 {
                    let mut winner = self.store.new_txn(false).await?;
                    winner.set(b"transact-key", b"theirs").await?;
                    winner.commit().await?;
                }
                Ok(Box::new(7usize) as RetryAttemptValue)
            })
        }
    }

    fn loses_once(store: &Arc<RegolithStore>) -> (RetryAttempt, Arc<AtomicUsize>) {
        let runs = Arc::new(AtomicUsize::new(0));
        let attempt = Box::new(LosesOnce {
            store: Arc::clone(store),
            runs: Arc::clone(&runs),
        });
        (attempt, runs)
    }

    #[test]
    fn the_committed_run_returns_its_value_as_the_callers_type() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let (attempt, runs) = loses_once(&store);
            let value: usize = transact(&*store, engine_retry_options(1), None, attempt)
                .await
                .unwrap();
            assert_eq!(value, 7);
            assert_eq!(runs.load(Ordering::SeqCst), 2);
        })
        .unwrap()
    }

    #[test]
    fn a_value_of_another_type_is_an_error_not_a_panic() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let (attempt, _) = loses_once(&store);
            let error = transact::<_, String>(&*store, engine_retry_options(1), None, attempt)
                .await
                .unwrap_err();
            assert!(matches!(error, RetryAttemptError::Storage(Error::Other(_))));
            let read = store.new_txn(true).await.unwrap();
            assert_eq!(
                read.get(b"transact-key").await.unwrap().as_deref(),
                Some(&b"theirs"[..])
            );
            read.discard();
        })
        .unwrap()
    }

    struct WritesWithHook {
        committed: Arc<AtomicUsize>,
    }

    impl RetryAttemptFn for WritesWithHook {
        fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
            Box::pin(async move {
                let mut io = txn.begin_attempt_io()?;
                io.set(b"fresh", b"mine").await?;
                let committed = Arc::clone(&self.committed);
                let mut callbacks = TxnCallbacks::default();
                callbacks.on_commit(OnCommit::Sync(Box::new(move || {
                    committed.fetch_add(1, Ordering::SeqCst);
                })))?;
                txn.finish_attempt_io(io, callbacks)?;
                Ok(Box::new(7usize) as RetryAttemptValue)
            })
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.txn.retry_result")]
    fn a_mismatched_result_cannot_commit_writes_or_hooks() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let committed = Arc::new(AtomicUsize::new(0));
            let attempt = || {
                Box::new(WritesWithHook {
                    committed: Arc::clone(&committed),
                })
            };

            let error = transact::<_, String>(&store, engine_retry_options(1), None, attempt())
                .await
                .unwrap_err();
            assert!(matches!(
                error,
                RetryAttemptError::Storage(Error::Other(message))
                    if message == "a transaction attempt returned a value of another type"
            ));
            let read = store.new_txn(true).await.unwrap();
            assert!(read.get(b"fresh").await.unwrap().is_none());
            read.discard();
            assert_eq!(committed.load(Ordering::SeqCst), 0);

            let value: usize = transact(&store, engine_retry_options(1), None, attempt())
                .await
                .unwrap();
            assert_eq!(value, 7);
            let read = store.new_txn(true).await.unwrap();
            assert_eq!(
                read.get(b"fresh").await.unwrap().as_deref(),
                Some(&b"mine"[..])
            );
            read.discard();
            assert_eq!(committed.load(Ordering::SeqCst), 1);
        })
        .unwrap()
    }

    /// The counters are process-wide, so the test reads how much each grew.
    #[test]
    fn a_named_layer_counts_re_runs_successes_and_exhaustions() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let before = telemetry::conflict_metrics_snapshot().push_marker;

            let (attempt, _) = loses_once(&store);
            let _: usize = transact(
                &*store,
                engine_retry_options(1),
                Some(RetryLayer::PushMarker),
                attempt,
            )
            .await
            .unwrap();
            let retried = telemetry::conflict_metrics_snapshot().push_marker;
            assert!(retried.attempts > before.attempts, "{retried:?}");
            assert!(retried.successes > before.successes, "{retried:?}");

            let (attempt, _) = loses_once(&store);
            let error = transact::<_, usize>(
                &*store,
                engine_retry_options(0),
                Some(RetryLayer::PushMarker),
                attempt,
            )
            .await
            .unwrap_err();
            assert!(matches!(error, RetryAttemptError::Exhausted(_)));
            let exhausted = telemetry::conflict_metrics_snapshot().push_marker;
            assert!(exhausted.exhaustions > retried.exhaustions, "{exhausted:?}");
        })
        .unwrap()
    }
}
