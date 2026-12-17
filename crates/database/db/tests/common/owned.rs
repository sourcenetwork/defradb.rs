//! Running test work on an explicit transaction where it lives: on the
//! worker that owns it, as one request, with the transaction lent to the
//! work's handles.

use std::sync::Arc;

use db::DbTransactionRegistry;
use defra_core::thread_bounds::MaybeBoxFuture;
use query::txn::{txn_job, TransactionContext, TransactionRegistry};
use query::TransactionHandle;

/// Runs `work` on the transaction `handle` names, with its context.
pub async fn in_txn<T, W>(
    registry: &DbTransactionRegistry,
    handle: &TransactionHandle,
    work: W,
) -> T
where
    T: Send + 'static,
    W: InTxnCallback<T> + Send + 'static,
{
    registry
        .run(
            handle,
            None,
            txn_job(move |turn| {
                Box::pin(async move {
                    let context = turn.context().expect("the owner lends the transaction");
                    work(context).await
                })
            }),
        )
        .await
        .expect("the transaction's owner runs the work")
}

pub trait InTxnCallback<T>:
    FnOnce(Arc<dyn TransactionContext>) -> MaybeBoxFuture<'static, T>
where
    T: Send + 'static,
{
}

impl<CallbackImplementation, T> InTxnCallback<T> for CallbackImplementation
where
    T: Send + 'static,
    CallbackImplementation:
        FnOnce(Arc<dyn TransactionContext>) -> MaybeBoxFuture<'static, T> + ?Sized,
{
}
