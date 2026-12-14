//! Transaction management for query execution.
//!
//! Plan-layer primitives (`TransactionContext`, `TransactionHandle`,
//! `TransactionRegistry` and the request's `TxnTurn`) live in the sibling
//! modules here. `TransactionGuard` lives in `guard`; it is generic over the
//! runner-layer `QueryExecutor` trait.

mod collections;
mod context;
mod guard;
mod handle;
mod registry;
mod source_nac;
mod turn;

#[cfg(test)]
mod tests;

pub use collections::TxnCollections;
pub use context::{
    check_doc_access, check_doc_read_access, check_doc_read_access_as, TransactionContext,
};
pub use guard::TransactionGuard;
pub use handle::TransactionHandle;
pub use registry::{
    NoOpTransactionRegistry, TransactionOutcome, TransactionRegistry, WriteOutcome,
};
pub use source_nac::{
    embedded_source_permission_job, host_source_permission_job, source_permission_job,
    SourcePermission,
};
pub use turn::{txn_job, SharedTurn, TxnJob, TxnOperation, TxnTurn};
