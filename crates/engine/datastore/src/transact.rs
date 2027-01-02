//! Engine transactions over the namespaced datastore facade.
//!
//! [`transact`] runs a body in one engine transaction of a store through
//! [`storage::corekv::transact()`]: each run gets a fresh [`BasicTxn`] over the
//! attempt, lent mutably so the body's future stays `Send`, and the body
//! reads and writes through the same namespace views as any other datastore
//! code; the store commits the run that wins. The
//! body may run more than once, so anything with an effect outside the
//! transaction is prepared before it.
//!
//! ```ignore
//! let added: usize = datastore::transact(&store, retry, move |txn| {
//!     Box::pin(mark(txn, keys.clone()))
//! })
//! .await?;
//! ```

use std::any::Any;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;

use storage::corekv::{
    MaybeSend, RetryAttemptError, RetryAttemptFn, RetryAttemptFuture, RetryOptions, RetryTxn, Store,
};

use crate::{BasicTxn, Error};

/// One attempt's typed value or datastore failure, borrowing its transaction.
#[cfg(not(target_arch = "wasm32"))]
pub type TransactFuture<'transaction, T, Abort> =
    Pin<Box<dyn Future<Output = crate::Result<T, Abort>> + Send + 'transaction>>;
#[cfg(target_arch = "wasm32")]
pub type TransactFuture<'transaction, T, Abort> =
    Pin<Box<dyn Future<Output = crate::Result<T, Abort>> + 'transaction>>;

/// Run `body` in an engine-owned attempt and return the value that committed.
/// Caller refusals stay typed; default datastore failures can use [`Error::widen`].
/// A raw storage call using `?` retains the contextual [`Error::Storage`]
/// conversion. Use `.map_err(Error::Engine)` to relay a bare engine failure.
pub async fn transact<S, T, Abort, F>(
    store: &S,
    options: RetryOptions,
    body: F,
) -> crate::Result<T, Abort>
where
    S: Store + ?Sized,
    T: Any + MaybeSend,
    Abort: Any + MaybeSend,
    F: TransactCallback<T, Abort> + MaybeSend + 'static,
{
    storage::corekv::transact(
        store,
        options,
        None,
        Box::new(FacadeAttempt::<F, T, Abort> {
            body,
            crdts: store.crdts().clone(),
            output: PhantomData,
        }),
    )
    .await
    .map_err(|error| match error {
        RetryAttemptError::Storage(source) => Error::Engine(source),
        RetryAttemptError::Exhausted(conflict) => Error::Exhausted(conflict),
        RetryAttemptError::Abort(value) => *value
            .downcast::<Error<Abort>>()
            .unwrap_or_else(|_| unreachable!("the datastore attempt boxes its own typed error")),
    })
}

struct FacadeAttempt<F, T, Abort> {
    body: F,
    crdts: storage::Crdts,
    output: PhantomData<fn() -> (T, Abort)>,
}

impl<F, T, Abort> RetryAttemptFn for FacadeAttempt<F, T, Abort>
where
    F: TransactCallback<T, Abort> + MaybeSend,
    T: Any + MaybeSend,
    Abort: Any + MaybeSend,
{
    fn run<'transaction>(
        &'transaction mut self,
        retry: &'transaction mut dyn RetryTxn,
    ) -> RetryAttemptFuture<'transaction> {
        Box::pin(async move {
            let io = retry.begin_attempt_io()?;
            let mut txn = BasicTxn::from_retry_attempt_io(io, 0, self.crdts.clone());
            let value = (self.body)(&mut txn).await.map_err(|error| match error {
                Error::Engine(source) => RetryAttemptError::Storage(source),
                other => RetryAttemptError::Abort(Box::new(other)),
            })?;
            let (io, callbacks) = txn.into_retry_attempt_engine()?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(value) as storage::corekv::RetryAttemptValue)
        })
    }
}

pub trait TransactCallback<T, Abort>:
    for<'transaction> FnMut(&'transaction mut BasicTxn) -> TransactFuture<'transaction, T, Abort>
{
}

impl<Callback, T, Abort> TransactCallback<T, Abort> for Callback where
    Callback: for<'transaction> FnMut(
            &'transaction mut BasicTxn,
        ) -> TransactFuture<'transaction, T, Abort>
        + ?Sized
{
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use storage::corekv::engine_retry_options;
    use storage::RegolithStore;

    #[derive(Debug, thiserror::Error)]
    #[error("refused")]
    struct Refusal;

    /// A savepoint of an attempt takes back the writes and callbacks made
    /// since it, and nothing else, and the attempt goes on.
    #[test]
    fn an_attempt_rolls_back_to_its_savepoint_and_commits_the_rest() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let ran = Arc::new(regolith::sync::SegQueue::new());
            let seen = Arc::clone(&ran);
            let options = engine_retry_options(3);
            transact::<_, (), Refusal, _>(&store, options, move |txn| {
                let ran = Arc::clone(&seen);
                Box::pin(async move {
                    for (key, keeps) in [(b"a", true), (b"b", false), (b"c", true)] {
                        txn.set_savepoint().map_err(Error::widen)?;
                        txn.systemstore()
                            .set(key, b"v")
                            .await
                            .map_err(Error::widen)?;
                        let ran = Arc::clone(&ran);
                        txn.systemstore()
                            .on_commit(storage::corekv::OnCommit::Sync(Box::new(move || {
                                ran.push(key[0])
                            })))
                            .await
                            .map_err(Error::widen)?;
                        match keeps {
                            true => txn.release_savepoint().map_err(Error::widen)?,
                            false => txn.rollback_to_savepoint().map_err(Error::widen)?,
                        }
                    }
                    Ok(())
                })
            })
            .await
            .unwrap();

            let txn = BasicTxn::new(&store, 0, true).await.unwrap();
            let mut kept = Vec::new();
            for key in [b"a", b"b", b"c"] {
                kept.push(txn.systemstore().has(key).await.unwrap());
            }
            assert_eq!(kept, [true, false, true]);
            assert_eq!(
                (ran.pop(), ran.pop(), ran.pop()),
                (Some(b'a'), Some(b'c'), None)
            );
        })
        .unwrap();
    }

    async fn count_marks(txn: &mut BasicTxn, keys: Vec<Vec<u8>>) -> crate::Result<usize> {
        let systemstore = txn.systemstore();
        let mut marked = 0usize;
        for key in &keys {
            if systemstore.get(key).await?.is_none() {
                systemstore.set(key, b"marked").await?;
                marked += 1;
            }
        }
        Ok(marked)
    }

    #[test]
    fn the_body_commits_through_the_facade_and_returns_its_value() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let keys = vec![b"a".to_vec(), b"b".to_vec()];

            let first = keys.clone();
            let marked: usize = transact(&*store, engine_retry_options(1), move |txn| {
                Box::pin(count_marks(txn, first.clone()))
            })
            .await
            .unwrap();
            assert_eq!(marked, 2);

            let again: usize = transact(&*store, engine_retry_options(1), move |txn| {
                Box::pin(count_marks(txn, keys.clone()))
            })
            .await
            .unwrap();
            assert_eq!(again, 0, "the first transaction's writes committed");
        })
        .unwrap()
    }

    #[test]
    fn an_error_from_the_body_ends_the_transaction_with_nothing_written() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let error = transact::<_, usize, Refusal, _>(&*store, engine_retry_options(1), |txn| {
                Box::pin(async move {
                    txn.systemstore()
                        .set(b"a", b"never")
                        .await
                        .map_err(Error::widen)?;
                    Err(Error::Abort(Refusal))
                })
            })
            .await
            .unwrap_err();
            assert!(matches!(error, Error::Abort(Refusal)));

            let marked: usize = transact(&*store, engine_retry_options(1), |txn| {
                Box::pin(count_marks(txn, vec![b"a".to_vec()]))
            })
            .await
            .unwrap();
            assert_eq!(marked, 1, "the refused body wrote nothing");
        })
        .unwrap()
    }

    #[test]
    fn default_error_remains_shareable_while_abort_values_need_not_be_sync() {
        fn shared_error<Value>()
        where
            Value: std::error::Error + Send + Sync,
        {
        }
        shared_error::<Error>();
    }

    #[derive(Debug, thiserror::Error)]
    #[error("typed refusal")]
    struct TypedRefusal(std::cell::RefCell<u32>);

    #[test]
    fn typed_non_sync_refusal_keeps_its_allocation_and_discards_its_writes() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let refusal = Box::new(TypedRefusal(std::cell::RefCell::new(42)));
            let original = refusal.as_ref() as *const TypedRefusal as usize;
            let mut refusal = Some(refusal);
            let error = transact::<_, usize, Box<TypedRefusal>, _>(
                &store,
                engine_retry_options(2),
                move |txn| {
                    let refusal = refusal.take().expect("an aborted body is not retried");
                    Box::pin(async move {
                        txn.systemstore()
                            .set(b"typed", b"never")
                            .await
                            .map_err(Error::widen)?;
                        Err(Error::Abort(refusal))
                    })
                },
            )
            .await
            .unwrap_err();
            assert_eq!(format!("{error:?}"), "Abort(<typed domain error>)");
            let refusal = error.into_abort().unwrap();
            assert_eq!(refusal.as_ref() as *const TypedRefusal as usize, original);
            assert_eq!(*refusal.0.borrow(), 42);
            let marked = transact(&store, engine_retry_options(1), |txn| {
                Box::pin(count_marks(txn, vec![b"typed".to_vec()]))
            })
            .await
            .unwrap();
            assert_eq!(marked, 1, "the aborted attempt committed nothing");
        })
        .unwrap();
    }

    #[test]
    fn raw_storage_failures_keep_their_context_through_a_typed_attempt() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let error = transact::<_, (), Refusal, _>(&store, engine_retry_options(1), |_txn| {
                Box::pin(async move {
                    let raw: storage::Result<()> = Err(storage::Error::NotFound);
                    raw?;
                    Ok(())
                })
            })
            .await
            .unwrap_err();
            assert_eq!(error.to_string(), "storage error: key not found");
            let error = error.into_abort().unwrap_err();
            assert!(matches!(error, Error::Storage(storage::Error::NotFound)));
            let source = std::error::Error::source(&error).unwrap();
            assert!(source.downcast_ref::<storage::Error>().is_some());
        })
        .unwrap();
    }

    /// How often the abort callbacks of a body ran: one registered on the
    /// transaction's own list, which counts 1, and one registered through a
    /// shared reference, which counts 10.
    #[derive(Clone, Default)]
    struct Aborts(Arc<std::sync::atomic::AtomicUsize>);

    impl Aborts {
        fn counting(&self, by: usize) -> storage::corekv::OnAbort {
            let count = Arc::clone(&self.0);
            storage::corekv::OnAbort::Sync(Box::new(move || {
                count.fetch_add(by, std::sync::atomic::Ordering::SeqCst);
            }))
        }

        fn register(&self, txn: &mut BasicTxn) {
            txn.on_abort(self.counting(1));
            txn.on_abort_shared(self.counting(10));
        }

        fn ran(&self) -> usize {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[test]
    fn a_body_that_fails_runs_the_transactions_own_abort_callbacks() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let aborts = Aborts::default();
            let registered = aborts.clone();
            transact::<_, (), Refusal, _>(&store, engine_retry_options(1), move |txn| {
                registered.register(txn);
                Box::pin(async move { Err(Error::Abort(Refusal)) })
            })
            .await
            .unwrap_err();
            assert_eq!(aborts.ran(), 11);
        })
        .unwrap()
    }

    #[test]
    fn a_body_that_is_dropped_runs_the_transactions_own_abort_callbacks() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let aborts = Aborts::default();
            let registered = aborts.clone();
            let mut running = Box::pin(transact::<_, (), Refusal, _>(
                &store,
                engine_retry_options(1),
                move |txn| {
                    registered.register(txn);
                    Box::pin(std::future::pending())
                },
            ));
            assert!(futures::poll!(running.as_mut()).is_pending());
            assert_eq!(aborts.ran(), 0, "the body is still running");
            drop(running);
            assert_eq!(aborts.ran(), 11);
        })
        .unwrap()
    }

    /// The body succeeds, but a view it kept stops the transaction from going
    /// back to the engine. What the view still holds ends with the view.
    #[test]
    fn a_transaction_the_engine_cannot_take_back_runs_its_abort_callbacks() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let aborts = Aborts::default();
            let registered = aborts.clone();
            let kept = Arc::new(regolith::sync::OnceCell::new());
            let keep = Arc::clone(&kept);
            transact::<_, (), Refusal, _>(&store, engine_retry_options(1), move |txn| {
                registered.register(txn);
                assert!(keep.set(txn.datastore()).is_ok());
                Box::pin(async { Ok(()) })
            })
            .await
            .unwrap_err();
            assert_eq!(aborts.ran(), 1, "the transaction's own list");
            drop(kept);
            assert_eq!(aborts.ran(), 11);
        })
        .unwrap()
    }

    #[test]
    fn a_body_that_commits_runs_no_abort_callback() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let aborts = Aborts::default();
            let registered = aborts.clone();
            transact::<_, (), Refusal, _>(&store, engine_retry_options(1), move |txn| {
                registered.register(txn);
                Box::pin(async { Ok(()) })
            })
            .await
            .unwrap();
            assert_eq!(aborts.ran(), 0);
        })
        .unwrap()
    }
}
