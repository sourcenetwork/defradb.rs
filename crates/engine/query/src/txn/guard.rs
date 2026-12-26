//! Owning transaction guard with synchronous cancellation cleanup.

use defra_core::RequestContext;

use crate::error::TransactionError;

use super::TransactionHandle;

/// A guard that ensures a transaction is properly finalized.
///
/// This type provides compile-time safety by consuming itself on `commit()` or
/// `rollback()`, preventing use-after-finalization bugs.
///
/// Dropping the guard removes the registry entry without committing, including
/// when its task is aborted or the async runtime has stopped. Cloned handles
/// are non-owning IDs and do not keep the entry alive. In-flight context users
/// may delay storage release until they also finish or are dropped.
///
/// Cancellation before finalization discards uncommitted writes. Once a commit
/// becomes durable it cannot be undone, even if cancellation interrupts its
/// post-commit callbacks. A cancelled commit therefore has an unknown outcome;
/// do not blindly retry non-idempotent writes. A competing explicit finalizer
/// that already removed the entry owns that outcome.
///
/// # Example
///
/// ```ignore
/// use query::{QueryExecutor, QueryRequest, TransactionGuard};
/// use query::error::TransactionError;
///
/// async fn batch_operations<E>(
///     executor: &E,
///     queries: Vec<QueryRequest>,
/// ) -> query::Result<Vec<QueryResponse>>
/// where E: QueryExecutor,
/// {
///     let guard = TransactionGuard::begin_as(executor, RequestContext::default(), false).await?;
///     let mut responses = Vec::new();
///
///     for query in queries {
///         let resp = guard.execute(query).await;
///         if resp.has_errors() {
///             guard.discard().await?;  // Consumes guard, rolls back transaction
///             return Err(TransactionError::execution("query failed").into());
///         }
///         responses.push(resp);
///     }
///
///     guard.commit().await?;  // Consumes guard, commits transaction
///     Ok(responses)
/// }
/// ```
#[must_use = "dropping the guard abandons the transaction"]
pub struct TransactionGuard<'a, E>
where
    E: crate::QueryExecutor + ?Sized,
{
    executor: &'a E,
    /// The context it was begun in; `None` when begun in the ambient one,
    /// which each later call then reads afresh.
    context: Option<RequestContext>,
    /// Who its drop abandons it as: the request that began it.
    opener: RequestContext,
    pub(crate) handle: Option<TransactionHandle>,
}

impl<'a, E> TransactionGuard<'a, E>
where
    E: crate::QueryExecutor + ?Sized,
{
    /// Begin a new transaction and return a guard for it, in
    /// [`RequestContext::ambient`].
    ///
    /// Dropping the returned guard abandons the transaction.
    pub async fn begin(executor: &'a E, readonly: bool) -> crate::Result<Self> {
        let opener = RequestContext::ambient();
        let handle = executor.begin_txn(readonly).await?;
        Ok(Self {
            executor,
            context: None,
            opener,
            handle: Some(handle),
        })
    }

    /// Begin a new transaction for the request `context` serves and return a
    /// guard for it.
    ///
    /// Dropping the returned guard abandons the transaction.
    pub async fn begin_as(
        executor: &'a E,
        context: RequestContext,
        readonly: bool,
    ) -> crate::Result<Self> {
        let handle = executor.begin_txn_as(&context, readonly).await?;
        Ok(Self {
            executor,
            opener: context.clone(),
            context: Some(context),
            handle: Some(handle),
        })
    }

    /// Take ownership of `handle`, a transaction already begun for the
    /// request `context` serves: dropping the returned guard abandons it.
    pub fn adopt(executor: &'a E, context: RequestContext, handle: TransactionHandle) -> Self {
        Self {
            executor,
            opener: context.clone(),
            context: Some(context),
            handle: Some(handle),
        }
    }

    /// Transfer the handle to a new owner, without abandoning the transaction.
    /// The new owner must finalize or abandon it.
    pub fn into_handle(mut self) -> Option<TransactionHandle> {
        self.handle.take()
    }

    /// Execute a query within this transaction, in the context it was begun
    /// in.
    pub async fn execute(&self, request: crate::QueryRequest) -> crate::QueryResponse {
        match &self.handle {
            Some(handle) => {
                let request = match &self.context {
                    Some(context) => request.with_context(context.clone()),
                    None => request,
                };
                self.executor.execute_in_txn(request, handle).await
            }
            None => crate::QueryResponse::error("transaction already finalized"),
        }
    }

    /// Get the transaction handle for inspection (e.g., logging).
    pub fn handle(&self) -> Option<&TransactionHandle> {
        self.handle.as_ref()
    }

    /// Commit the transaction and consume the guard.
    ///
    /// After calling this, the guard cannot be used again (compile-time enforced).
    /// A commit that fails, a retryable refusal included, leaves the
    /// transaction to the guard, whose drop abandons it: nothing is committed,
    /// and the caller runs the transaction again in a new one.
    pub async fn commit(mut self) -> crate::Result<()> {
        let handle = self
            .handle
            .as_ref()
            .ok_or_else(|| TransactionError::already_finalized("transaction already finalized"))?;
        match &self.context {
            Some(context) => self.executor.commit_txn_as(context, handle).await?,
            None => self.executor.commit_txn(handle).await?,
        }
        self.handle = None;
        Ok(())
    }

    /// Discard the transaction and consume the guard.
    ///
    /// After calling this, the guard cannot be used again (compile-time enforced).
    pub async fn discard(mut self) -> crate::Result<()> {
        let handle = self
            .handle
            .as_ref()
            .ok_or_else(|| TransactionError::already_finalized("transaction already finalized"))?;
        match &self.context {
            Some(context) => self.executor.discard_txn_as(context, handle).await?,
            None => self.executor.discard_txn(handle).await?,
        }
        self.handle = None;
        Ok(())
    }
}

impl<E> Drop for TransactionGuard<'_, E>
where
    E: crate::QueryExecutor + ?Sized,
{
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            self.executor.abandon_txn(&self.opener, handle);
        }
    }
}
