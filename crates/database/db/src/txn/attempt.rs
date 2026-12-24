//! One engine-retried write as a closure over a fresh [`DbTxn`]: the closure
//! runs once per attempt, and a conflict runs it again on fresh reads.

use std::future::Future;
use std::sync::Arc;

use defra_core::thread_bounds::{MaybeBoxFuture, MaybeSend};
use storage::corekv::{
    RetryAttempt, RetryAttemptError, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue,
    RetryTxn, Store,
};

use crate::txn::{DbTxn, LentTxn};
use crate::{Error, Result};

#[cfg(not(target_arch = "wasm32"))]
type DynSharedAttempt<T, E> = dyn for<'transaction> FnMut(
        &'transaction DbTxn,
    ) -> MaybeBoxFuture<'transaction, std::result::Result<T, E>>
    + Send;
#[cfg(target_arch = "wasm32")]
type DynSharedAttempt<T, E> =
    dyn for<'transaction> FnMut(
        &'transaction DbTxn,
    ) -> MaybeBoxFuture<'transaction, std::result::Result<T, E>>;

#[cfg(not(target_arch = "wasm32"))]
type DynMutAttempt<T> = dyn for<'transaction> FnMut(&'transaction mut DbTxn) -> MaybeBoxFuture<'transaction, Result<T>>
    + Send;
#[cfg(target_arch = "wasm32")]
type DynMutAttempt<T> =
    dyn for<'transaction> FnMut(&'transaction mut DbTxn) -> MaybeBoxFuture<'transaction, Result<T>>;

#[cfg(not(target_arch = "wasm32"))]
type DynLentAttempt<T, E> = dyn for<'transaction> FnMut(
        &'transaction mut LentTxn,
    ) -> MaybeBoxFuture<'transaction, std::result::Result<T, E>>
    + Send;
#[cfg(target_arch = "wasm32")]
type DynLentAttempt<T, E> =
    dyn for<'transaction> FnMut(
        &'transaction mut LentTxn,
    ) -> MaybeBoxFuture<'transaction, std::result::Result<T, E>>;

#[inline(never)]
fn begin_attempt(
    db: &crate::database::DB,
    retry: &mut dyn RetryTxn,
) -> std::result::Result<DbTxn, RetryAttemptError> {
    let io = retry.begin_attempt_io()?;
    Ok(db
        .new_db_txn(datastore::BasicTxn::from_retry_attempt_io(
            io,
            0,
            db.crdts().clone(),
        ))
        .on_store(Arc::clone(db.store())))
}

#[inline(never)]
fn finish_attempt(
    retry: &mut dyn RetryTxn,
    txn: DbTxn,
) -> std::result::Result<(), RetryAttemptError> {
    let (io, callbacks) = txn
        .into_retry_attempt()
        .map_err(crate::error::retry_io_error)?;
    retry.finish_attempt_io(io, callbacks)?;
    Ok(())
}

#[inline(never)]
fn finish_lent_attempt(
    retry: &mut dyn RetryTxn,
    txn: LentTxn,
) -> std::result::Result<(), RetryAttemptError> {
    let txn = Arc::try_unwrap(txn).map_err(|_| {
        RetryAttemptError::Abort(Box::new(crate::Error::Other(
            "an attempt transaction was still lent when its work ended".into(),
        )))
    })?;
    finish_attempt(retry, txn)
}

async fn run_shared_attempt<T, E>(
    db: &crate::database::DB,
    retry: &mut dyn RetryTxn,
    run: &mut DynSharedAttempt<T, E>,
) -> std::result::Result<RetryAttemptValue, RetryAttemptError>
where
    T: Send + 'static,
    E: MaybeSend + 'static,
{
    let txn = begin_attempt(db, retry)?;
    let value = run(&txn)
        .await
        .map_err(|error| RetryAttemptError::Abort(Box::new(error)))?;
    finish_attempt(retry, txn)?;
    Ok(Box::new(value) as RetryAttemptValue)
}

async fn run_mut_attempt<T>(
    db: &crate::database::DB,
    retry: &mut dyn RetryTxn,
    run: &mut DynMutAttempt<T>,
) -> std::result::Result<RetryAttemptValue, RetryAttemptError>
where
    T: Send + 'static,
{
    let mut txn = begin_attempt(db, retry)?;
    let value = run(&mut txn)
        .await
        .map_err(|error| RetryAttemptError::Abort(Box::new(error)))?;
    finish_attempt(retry, txn)?;
    Ok(Box::new(value) as RetryAttemptValue)
}

async fn run_lent_attempt<T, E>(
    db: &crate::database::DB,
    retry: &mut dyn RetryTxn,
    run: &mut DynLentAttempt<T, E>,
) -> std::result::Result<RetryAttemptValue, RetryAttemptError>
where
    T: Send + 'static,
    E: Send + 'static,
{
    let mut txn: LentTxn = Arc::new(begin_attempt(db, retry)?);
    let value = run(&mut txn)
        .await
        .map_err(|error| RetryAttemptError::Abort(Box::new(error)))?;
    finish_lent_attempt(retry, txn)?;
    Ok(Box::new(value) as RetryAttemptValue)
}

fn unpack_attempt_result<T, E>(
    outcome: std::result::Result<RetryAttemptValue, RetryAttemptError>,
) -> std::result::Result<T, E>
where
    T: Send + 'static,
    E: From<Error> + MaybeSend + 'static,
{
    let value = outcome.map_err(|error| match error.downcast_abort::<E>() {
        Ok(end) => end,
        Err(error) => E::from(Error::Storage(error.into_storage())),
    })?;
    value
        .downcast::<T>()
        .map(|value| *value)
        .map_err(|_| E::from(Error::Other("invalid retried attempt result".into())))
}

struct DbAttempt<F, E> {
    db: Arc<crate::database::DB>,
    run: F,
    ends: std::marker::PhantomData<fn() -> E>,
}

struct DbAttemptMut<F> {
    db: Arc<crate::database::DB>,
    run: F,
}

struct DbAttemptWithTxn<F, E> {
    db: Arc<crate::database::DB>,
    run: F,
    ends: std::marker::PhantomData<fn() -> E>,
}

impl<F, T, E> RetryAttemptFn for DbAttempt<F, E>
where
    F: MaybeSend + 'static + DbAttemptCallback<DbTxn, E, Value = T>,
    T: Send + 'static,
    E: MaybeSend + 'static,
{
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(run_shared_attempt(&self.db, retry, &mut self.run))
    }
}

impl<F, T> RetryAttemptFn for DbAttemptMut<F>
where
    F: MaybeSend + 'static + DbAttemptMutCallback<DbTxn, Value = T>,
    T: Send + 'static,
{
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(run_mut_attempt(&self.db, retry, &mut self.run))
    }
}

impl<F, T, E> RetryAttemptFn for DbAttemptWithTxn<F, E>
where
    F: MaybeSend + 'static + DbAttemptMutCallback<LentTxn, E, Value = T>,
    E: Send + 'static,
    T: Send + 'static,
{
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(run_lent_attempt(&self.db, retry, &mut self.run))
    }
}

impl crate::database::DB {
    async fn transact_db_erased(
        self: &Arc<Self>,
        attempt: RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, RetryAttemptError> {
        self.store()
            .transact_retry(self.options().retry_options(), attempt)
            .await
    }

    async fn transact_db_typed<T, E>(
        self: &Arc<Self>,
        attempt: RetryAttempt,
    ) -> std::result::Result<T, E>
    where
        T: Send + 'static,
        E: From<Error> + MaybeSend + 'static,
    {
        unpack_attempt_result(self.transact_db_erased(attempt).await)
    }

    /// Run `run` in an engine-retried transaction under the node's retry
    /// policy, and return what the attempt that committed returned.
    pub(crate) fn transact_db<'db, T, F>(
        self: &'db Arc<Self>,
        run: F,
    ) -> impl Future<Output = Result<T>> + use<'db, T, F>
    where
        F: MaybeSend + 'static + DbAttemptCallback<DbTxn, Error, Value = T>,
        T: Send + 'static,
    {
        self.transact_db_or_end(run)
    }

    /// [`Self::transact_db`] for a closure that may end the attempt with
    /// something for its caller to act on before it runs another.
    pub(crate) fn transact_db_or_end<'db, T, E, F>(
        self: &'db Arc<Self>,
        run: F,
    ) -> impl Future<Output = std::result::Result<T, E>> + use<'db, T, E, F>
    where
        F: MaybeSend + 'static + DbAttemptCallback<DbTxn, E, Value = T>,
        T: Send + 'static,
        E: From<Error> + MaybeSend + 'static,
    {
        let attempt: RetryAttempt = Box::new(DbAttempt {
            db: Arc::clone(self),
            run,
            ends: std::marker::PhantomData,
        });
        self.transact_db_typed(attempt)
    }

    /// Run `run` in an engine-retried transaction with mutable access to the
    /// attempt's [`DbTxn`], returning what the committing attempt returned.
    pub(crate) fn transact_db_mut<'db, T, F>(
        self: &'db Arc<Self>,
        run: F,
    ) -> impl Future<Output = Result<T>> + use<'db, T, F>
    where
        F: MaybeSend + 'static + DbAttemptMutCallback<DbTxn, Value = T>,
        T: Send + 'static,
    {
        let attempt: RetryAttempt = Box::new(DbAttemptMut {
            db: Arc::clone(self),
            run,
        });
        self.transact_db_typed(attempt)
    }

    /// Run `run` in an engine-retried transaction, lending that transaction
    /// to the closure for reads. Once the closure returns, every handle is
    /// gone, so the engine can commit the attempt it read and wrote in.
    pub(crate) fn transact_db_with_txn<'db, T, F, E>(
        self: &'db Arc<Self>,
        run: F,
    ) -> impl Future<Output = std::result::Result<T, E>> + use<'db, T, F, E>
    where
        F: MaybeSend + 'static + DbAttemptMutCallback<LentTxn, E, Value = T>,
        E: From<Error> + Send + 'static,
        T: Send + 'static,
    {
        let attempt: RetryAttempt = Box::new(DbAttemptWithTxn {
            db: Arc::clone(self),
            run,
            ends: std::marker::PhantomData,
        });
        self.transact_db_typed(attempt)
    }
}

pub(crate) trait DbAttemptCallback<Txn, E>:
    for<'transaction> FnMut(
    &'transaction Txn,
) -> MaybeBoxFuture<'transaction, std::result::Result<Self::Value, E>>
{
    type Value: Send + 'static;
}

/// An attempt's work when it needs the attempt's own [`DbTxn`] by `mut`
/// reference, which [`DbAttemptCallback`] lends only by shared reference.
pub(crate) trait DbAttemptMutCallback<Txn, E = Error>:
    for<'transaction> FnMut(
    &'transaction mut Txn,
) -> MaybeBoxFuture<'transaction, std::result::Result<Self::Value, E>>
{
    type Value: Send + 'static;
}

impl<Callback, Txn, Value, E> DbAttemptMutCallback<Txn, E> for Callback
where
    Value: Send + 'static,
    Callback: for<'transaction> FnMut(
            &'transaction mut Txn,
        )
            -> MaybeBoxFuture<'transaction, std::result::Result<Value, E>>
        + ?Sized,
{
    type Value = Value;
}

impl<Callback, Txn, Value, E> DbAttemptCallback<Txn, E> for Callback
where
    Value: Send + 'static,
    Callback: for<'transaction> FnMut(
            &'transaction Txn,
        )
            -> MaybeBoxFuture<'transaction, std::result::Result<Value, E>>
        + ?Sized,
{
    type Value = Value;
}
