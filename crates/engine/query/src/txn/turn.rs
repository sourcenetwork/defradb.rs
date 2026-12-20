//! One request's turn on a transaction.
//!
//! A registry runs every request for an explicit transaction where the
//! transaction lives, one at a time, in the order the requests arrived
//! ([`TransactionRegistry::run`](super::TransactionRegistry::run)). The
//! request gets a [`TxnTurn`] for as long as it runs: it lends the
//! transaction to the request's handles ([`TxnTurn::context`]) and opens and
//! closes the request's statement, whose writes are undone if it fails or
//! never finishes. Opening or closing a statement needs the transaction held
//! alone, so every handle the request was lent must be dropped first.

use std::sync::Arc;

use defra_core::thread_bounds::{MaybeBoxFuture, MaybeSend};

use crate::error::TransactionError;

use super::context::TransactionContext;

/// One request's exclusive turn on a transaction.
pub trait TxnTurn: MaybeSend {
    /// Whether the transaction is read-only.
    fn is_readonly(&self) -> bool;

    /// The transaction, lent to this request's handles.
    fn context(&mut self) -> crate::Result<Arc<dyn TransactionContext>>;

    /// Starts the request's statement: what it writes from here on is undone
    /// unless [`end_statement`](Self::end_statement) keeps it. A request that
    /// ends without ending its statement has it undone.
    fn begin_statement(&mut self) -> crate::Result<()>;

    /// Ends the statement, keeping its writes if `keep`, undoing them
    /// otherwise.
    fn end_statement(&mut self, keep: bool) -> crate::Result<()>;

    /// Pins `version`, a collection version the request selected (possibly
    /// inactive), for this turn, so every lookup of its name answers it; or
    /// clears the pin with `None`. A transaction that cannot pin refuses,
    /// rather than run the request against the active version.
    fn pin_collection(&mut self, version: Option<schema::CollectionVersion>) -> crate::Result<()> {
        match version {
            None => Ok(()),
            Some(_) => Err(TransactionError::not_supported(
                "working through a selected collection version is not supported here",
            )
            .into()),
        }
    }
}

/// Erased output of a [`TxnJob`] executed through a dynamically dispatched
/// [`TransactionRegistry`](super::TransactionRegistry).
///
/// The hot query-turn path stores the query turn outcome inline and unit
/// returns box a zero-sized type (no heap allocation), avoiding extra heap
/// allocations when dispatching through `dyn TransactionRegistry`.
pub struct TxnOutput(TxnOutputInner);

enum TxnOutputInner {
    Turned(crate::runner::turn::Turned),
    #[cfg(not(target_arch = "wasm32"))]
    Any(Box<dyn std::any::Any + Send>),
    #[cfg(target_arch = "wasm32")]
    Any(Box<dyn std::any::Any>),
}

impl TxnOutput {
    pub(crate) fn from_turned(turned: crate::runner::turn::Turned) -> Self {
        Self(TxnOutputInner::Turned(turned))
    }

    pub(crate) fn into_turned(self) -> crate::runner::turn::Turned {
        match self.0 {
            TxnOutputInner::Turned(turned) => turned,
            TxnOutputInner::Any(_) => unreachable!("TxnOutput did not hold a query turn outcome"),
        }
    }

    /// Wrap `value` as a type-erased transaction job output.
    pub(crate) fn from_value<T>(value: T) -> Self
    where
        T: MaybeSend + 'static,
    {
        Self(TxnOutputInner::Any(Box::new(value)))
    }

    /// Recover the concrete value stored by [`Self::from_value`].
    pub(crate) fn into_value<T>(self) -> T
    where
        T: MaybeSend + 'static,
    {
        match self.0 {
            TxnOutputInner::Any(value) => *value
                .downcast::<T>()
                .expect("TxnOutput::Any requested as mismatched type"),
            TxnOutputInner::Turned(_) => {
                unreachable!("TxnOutput::Turned requested through into_value")
            }
        }
    }
}

/// The work of one request on a transaction, run where the transaction lives.
#[cfg(not(target_arch = "wasm32"))]
pub type TxnJob<T> =
    Box<dyn for<'turn> FnOnce(&'turn mut dyn TxnTurn) -> MaybeBoxFuture<'turn, T> + Send + 'static>;
/// The work of one request on a transaction, run where the transaction lives.
#[cfg(target_arch = "wasm32")]
pub type TxnJob<T> =
    Box<dyn for<'turn> FnOnce(&'turn mut dyn TxnTurn) -> MaybeBoxFuture<'turn, T> + 'static>;

/// Boxes `job` as a [`TxnJob`], its signature fixed for every borrow of the
/// turn.
#[cfg(not(target_arch = "wasm32"))]
pub fn txn_job<T, F>(job: F) -> TxnJob<T>
where
    F: TxnOperation<T> + Send + 'static,
{
    Box::new(job)
}

/// Boxes `job` as a [`TxnJob`], its signature fixed for every borrow of the
/// turn.
#[cfg(target_arch = "wasm32")]
pub fn txn_job<T, F>(job: F) -> TxnJob<T>
where
    F: TxnOperation<T> + 'static,
{
    Box::new(job)
}

/// A turn over a context that has no statements of its own to undo: every
/// request gets the same context, and a statement keeps or undoes nothing.
/// For registries that hold no storage transaction (tests, mocks).
pub struct SharedTurn(pub Arc<dyn TransactionContext>);

impl TxnTurn for SharedTurn {
    fn is_readonly(&self) -> bool {
        self.0.is_readonly()
    }

    fn context(&mut self) -> crate::Result<Arc<dyn TransactionContext>> {
        Ok(Arc::clone(&self.0))
    }

    fn begin_statement(&mut self) -> crate::Result<()> {
        Ok(())
    }

    fn end_statement(&mut self, _keep: bool) -> crate::Result<()> {
        Ok(())
    }
}

/// One request that borrows its owning transaction for the returned future.
pub trait TxnOperation<T>:
    for<'turn> FnOnce(&'turn mut dyn TxnTurn) -> MaybeBoxFuture<'turn, T>
{
}

impl<Operation, T> TxnOperation<T> for Operation where
    Operation: for<'turn> FnOnce(&'turn mut dyn TxnTurn) -> MaybeBoxFuture<'turn, T> + ?Sized
{
}
