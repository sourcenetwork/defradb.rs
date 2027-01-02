//! Transaction management for query execution.
//!
//! Plan-layer primitives (`TransactionContext`, `TransactionHandle`,
//! `TransactionRegistry` and the request's `TxnTurn`) live in the sibling
//! modules here. `TransactionGuard` lives in `guard`; it is generic over the
//! runner-layer `QueryExecutor` trait.

pub(crate) mod collection_evidence;
mod collections;
mod context;
mod guard;
mod handle;
mod observed_owners;
mod read_access;
mod registry;
mod source_nac;
mod turn;

#[cfg(test)]
mod tests;

pub use collection_evidence::{
    decode_collection_registration, observe_collection_registration, CollectionEvidenceKey,
    COLLECTION_REGISTRATION, JOIN_EXISTING,
};
pub(crate) use collections::with_selected_version;
pub use collections::TxnCollections;
pub use context::{
    check_commit_read_access_as, check_doc_access_with_prepared_inputs,
    check_doc_access_with_projection, check_doc_read_access_as,
    check_doc_read_access_with_prepared_inputs, document_registration_with_prepared_inputs,
    document_registration_with_projection, AcpRegistrationProjection, TransactionContext,
};
pub use guard::TransactionGuard;
pub use handle::TransactionHandle;
pub use observed_owners::{ObservedOwners, OwnerAnswer, OwnerChanged, OwnersUnconfirmed};
pub use read_access::OverlayChecker;
pub use registry::{
    NoOpTransactionRegistry, TransactionOutcome, TransactionRegistry, WriteOutcome,
};
pub use source_nac::{
    embedded_source_permission_job, host_source_permission_job, source_permission_job,
    SourcePermission,
};
pub use turn::{txn_job, SharedTurn, TxnJob, TxnOperation, TxnOutput, TxnTurn};
