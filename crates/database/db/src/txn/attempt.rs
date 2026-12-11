//! One engine-retried write as a closure over a fresh [`DbTxn`]: the closure
//! runs once per attempt, and a conflict runs it again on fresh reads.

use std::sync::Arc;

use defra_core::thread_bounds::{MaybeBoxFuture, MaybeSend};
use storage::corekv::{
    RetryAttemptError, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryTxn, Store,
};

use crate::txn::{DbTxn, LentTxn};
use crate::{Error, Result};

struct DbAttempt<S, F, E>
where
    S: Store,
{
    db: Arc<crate::database::DB<S>>,
    run: F,
    ends: std::marker::PhantomData<fn() -> E>,
}

struct DbAttemptMut<S, F>
where
    S: Store,
{
    db: Arc<crate::database::DB<S>>,
    run: F,
}

struct DbAttemptWithTxn<S, F, E>
where
    S: Store,
{
    db: Arc<crate::database::DB<S>>,
    run: F,
    ends: std::marker::PhantomData<fn() -> E>,
}

impl<S, F, T, E> RetryAttemptFn for DbAttempt<S, F, E>
where
    S: Store + 'static,
    F: MaybeSend + DbAttemptCallback<DbTxn<S>, E, Value = T>,
    T: Send + 'static,
    E: MaybeSend + 'static,
{
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let io = retry.begin_attempt_io()?;
            let txn = self
                .db
                .new_db_txn(datastore::BasicTxn::from_retry_attempt_io(
                    io,
                    0,
                    self.db.crdts().clone(),
                ));
            let value = (self.run)(&txn)
                .await
                .map_err(|error| RetryAttemptError::Abort(Box::new(error)))?;
            let (io, callbacks) = txn
                .into_retry_attempt()
                .map_err(crate::error::retry_io_error)?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(value) as RetryAttemptValue)
        })
    }
}

impl<S, F, T> RetryAttemptFn for DbAttemptMut<S, F>
where
    S: Store + 'static,
    F: MaybeSend + DbAttemptMutCallback<DbTxn<S>, Value = T>,
    T: Send + 'static,
{
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let io = retry.begin_attempt_io()?;
            let mut txn = self
                .db
                .new_db_txn(datastore::BasicTxn::from_retry_attempt_io(
                    io,
                    0,
                    self.db.crdts().clone(),
                ));
            let value = (self.run)(&mut txn)
                .await
                .map_err(|error| RetryAttemptError::Abort(Box::new(error)))?;
            let (io, callbacks) = txn
                .into_retry_attempt()
                .map_err(crate::error::retry_io_error)?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(value) as RetryAttemptValue)
        })
    }
}

impl<S, F, T, E> RetryAttemptFn for DbAttemptWithTxn<S, F, E>
where
    S: Store + 'static,
    F: MaybeSend + DbAttemptCallback<LentTxn<S>, E, Value = T>,
    E: Send + 'static,
    T: Send + 'static,
{
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let io = retry.begin_attempt_io()?;
            let mut txn: LentTxn<S> = Arc::new(self.db.new_db_txn(
                datastore::BasicTxn::from_retry_attempt_io(io, 0, self.db.crdts().clone()),
            ));
            let value = (self.run)(&mut txn)
                .await
                .map_err(|error| RetryAttemptError::Abort(Box::new(error)))?;
            let txn = Arc::try_unwrap(txn).map_err(|_| {
                RetryAttemptError::Abort(Box::new(crate::Error::Other(
                    "an attempt transaction was still lent when its work ended".into(),
                )))
            })?;
            let (io, callbacks) = txn
                .into_retry_attempt()
                .map_err(crate::error::retry_io_error)?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(value) as RetryAttemptValue)
        })
    }
}

impl<S> crate::database::DB<S>
where
    S: Store + 'static,
{
    /// Run `run` in an engine-retried transaction under the node's retry
    /// policy, and return what the attempt that committed returned.
    pub(crate) async fn transact_db<T, F>(self: &Arc<Self>, run: F) -> Result<T>
    where
        F: MaybeSend + 'static + DbAttemptCallback<DbTxn<S>, Error, Value = T>,
        T: Send + 'static,
    {
        self.transact_db_or_end(run).await
    }

    /// [`Self::transact_db`] for a closure that may end the attempt with
    /// something for its caller to act on before it runs another.
    pub(crate) async fn transact_db_or_end<T, E, F>(
        self: &Arc<Self>,
        run: F,
    ) -> std::result::Result<T, E>
    where
        F: MaybeSend + 'static + DbAttemptCallback<DbTxn<S>, E, Value = T>,
        T: Send + 'static,
        E: From<Error> + MaybeSend + 'static,
    {
        let attempt = DbAttempt {
            db: Arc::clone(self),
            run,
            ends: std::marker::PhantomData,
        };
        let value = self
            .store()
            .transact_retry(self.options().retry_options(), Box::new(attempt))
            .await
            .map_err(|error| match error.downcast_abort::<E>() {
                Ok(end) => end,
                Err(error) => E::from(Error::Storage(error.into_storage())),
            })?;
        value
            .downcast::<T>()
            .map(|value| *value)
            .map_err(|_| E::from(Error::Other("invalid retried attempt result".into())))
    }

    /// Run `run` in an engine-retried transaction with mutable access to the
    /// attempt's [`DbTxn`], returning what the committing attempt returned.
    pub(crate) async fn transact_db_mut<T, F>(self: &Arc<Self>, run: F) -> Result<T>
    where
        F: MaybeSend + 'static + DbAttemptMutCallback<DbTxn<S>, Value = T>,
        T: Send + 'static,
    {
        let attempt = DbAttemptMut {
            db: Arc::clone(self),
            run,
        };
        let value = self
            .store()
            .transact_retry(self.options().retry_options(), Box::new(attempt))
            .await
            .map_err(|error| match error.downcast_abort::<Error>() {
                Ok(error) => error,
                Err(error) => Error::Storage(error.into_storage()),
            })?;
        value
            .downcast::<T>()
            .map(|value| *value)
            .map_err(|_| Error::Other("invalid retried attempt result".into()))
    }

    /// Run `run` in an engine-retried transaction, lending that transaction
    /// to the closure for reads. Once the closure returns, every handle is
    /// gone, so the engine can commit the attempt it read and wrote in.
    pub(crate) async fn transact_db_with_txn<T, F, E>(
        self: &Arc<Self>,
        run: F,
    ) -> std::result::Result<T, E>
    where
        F: MaybeSend + 'static + DbAttemptCallback<LentTxn<S>, E, Value = T>,
        E: From<Error> + Send + 'static,
        T: Send + 'static,
    {
        let attempt = DbAttemptWithTxn {
            db: Arc::clone(self),
            run,
            ends: std::marker::PhantomData,
        };
        let value = self
            .store()
            .transact_retry(self.options().retry_options(), Box::new(attempt))
            .await
            .map_err(|error| match error.downcast_abort::<E>() {
                Ok(error) => error,
                Err(error) => Error::Storage(error.into_storage()).into(),
            })?;
        value
            .downcast::<T>()
            .map(|value| *value)
            .map_err(|_| Error::Other("invalid retried attempt result".into()).into())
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
pub(crate) trait DbAttemptMutCallback<Txn>:
    for<'transaction> FnMut(&'transaction mut Txn) -> MaybeBoxFuture<'transaction, Result<Self::Value>>
{
    type Value: Send + 'static;
}

impl<Callback, Txn, Value> DbAttemptMutCallback<Txn> for Callback
where
    Value: Send + 'static,
    Callback: for<'transaction> FnMut(
            &'transaction mut Txn,
        ) -> MaybeBoxFuture<'transaction, Result<Value>>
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
