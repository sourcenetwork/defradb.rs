//! What a core error answers its client: the status class, the code and the
//! text every surface that serves the node API gives it.

use defra_core::CommitOutcome;
use query::error::{AnswerKind, ErrorAnswer};

use super::Error;
use crate::client::wire::WireError;

impl From<&Error> for ErrorAnswer {
    fn from(err: &Error) -> Self {
        let message = err.to_string();

        match err {
            Error::Transaction(source) | Error::QueryBoundary(source) => source.into(),
            Error::AddCollection(source) => match source.code() {
                Some(code) => Self::new(AnswerKind::Refused(code), message),
                None => Self::of_message(message),
            },
            Error::NotAuthorized { .. } => Self::new(AnswerKind::Unauthorized, message),
            Error::Wire(WireError::LensListing(_)) => Self::new(AnswerKind::Internal, message),
            Error::Wire(_) => Self::new(AnswerKind::BadRequest, message),
            // Work that did not finish on the pool: a retry while the pool
            // shuts down, the node's fault otherwise, told in the one
            // sentence a caller gets for either.
            Error::Worker(source) => {
                let kind = match source {
                    workers::Error::ShutDown => AnswerKind::ServiceUnavailable,
                    _ => AnswerKind::Internal,
                };
                Self::new(kind, source.report("database work"))
            }
            // A backup that fills the store is the store's fault, as a write's.
            Error::Backup(_) if err.is_storage_full() => {
                Self::new(AnswerKind::StorageFull, message)
            }
            #[cfg(not(target_arch = "wasm32"))]
            Error::Backup(crate::backup::BackupError::Store(failure)) => {
                store_backup_answer(failure.cause(), message)
            }
            // An export names its collections in the request: an unknown one
            // is the request's fault (`defra.backup.car.export.stream`).
            Error::Backup(crate::backup::BackupError::CollectionNotFound(_)) => {
                Self::new(AnswerKind::BadRequest, message)
            }
            Error::View(_)
            | Error::Backup(_)
            | Error::Block(_)
            | Error::DocAcp(_)
            | Error::DocumentAcp(_)
            | Error::EncryptedIndex(_)
            | Error::DacPolicy(_)
            | Error::NodeAcp(_)
            | Error::Nac(_) => Self::of_message(message),
            Error::CollectionNotFound(_)
            | Error::CollectionVersionNotFound(_)
            | Error::DocumentNotFound(_)
            | Error::EncryptedIndexMissing(_)
            | Error::TransactionNotFound(_) => Self::new(AnswerKind::NotFound, message),
            Error::Storage(source) if source.is_not_found() => {
                Self::new(AnswerKind::NotFound, message)
            }
            // A latched store refuses the commit before it applies anything.
            // The database reaches it through either wrapper: `Storage` on one
            // path and `Datastore(Storage(..))` on the autocommit path a
            // delete takes, so the latch class comes from the accessor
            // (`defra.txn.commit_outcome.not_committed`).
            error if error.is_wal_latched() && error.is_storage_full() => {
                Self::new(AnswerKind::StorageFull, message).with_commit(CommitOutcome::NotCommitted)
            }
            error if error.is_wal_latched() => {
                Self::new(AnswerKind::Internal, message).with_commit(CommitOutcome::NotCommitted)
            }
            error if error.is_storage_full() => Self::new(AnswerKind::StorageFull, message),
            Error::CollectionAlreadyExists(_)
            | Error::IndexDefinitionExists(_)
            | Error::EncryptedIndexExists(_) => Self::new(AnswerKind::Conflict, message),
            Error::Storage(source) if source.is_txn_conflict() => {
                Self::new(AnswerKind::TransactionConflict, message)
            }
            error if error.is_unique_constraint_violation() => {
                Self::new(AnswerKind::UniqueViolation, message)
            }
            Error::InvalidPatch(_)
            | Error::InvalidSchemaPatch(_)
            | Error::InvalidDocument(_)
            | Error::VectorDimensionMismatch(_)
            | Error::InvalidCollectionName(_)
            | Error::CollectionVersionIDEmpty
            | Error::ExplicitTxnMustUseForce
            | Error::UnsafePolicyTransition(_) => {
                Self::new(AnswerKind::UnprocessableEntity, message)
            }
            Error::DatabaseClosed | Error::NetworkNotSet => {
                Self::new(AnswerKind::ServiceUnavailable, message)
            }
            Error::Query(source) => source.into(),
            Error::Other(message) | Error::Acp(message) | Error::Lens(message) => {
                Self::of_message(message.clone())
            }
            // An operation only a node in development mode serves.
            Error::DevelopmentModeRequired(_) => Self::new(AnswerKind::Forbidden, message),
            Error::VectorEntryPointNotFound { .. }
            | Error::DiskAnnCodeLength { .. }
            | Error::DiskAnnCodeSlots { .. } => Self::of_message(message),
            _ => Self::new(AnswerKind::BadRequest, message),
        }
    }
}

/// The answer to a store backup's refusal or failure (`defra.backup.store`):
/// a backup directory another process holds is a conflict, a node shutting
/// down is unavailable, the engine's failure is the node's, and the rest are
/// the request's.
#[cfg(not(target_arch = "wasm32"))]
fn store_backup_answer(cause: &storage::StoreBackupError, message: String) -> ErrorAnswer {
    use storage::StoreBackupError;
    let kind = match cause {
        StoreBackupError::DirectoryInUse(_) => AnswerKind::Conflict,
        StoreBackupError::Worker(workers::Error::ShutDown) => AnswerKind::ServiceUnavailable,
        StoreBackupError::Engine { .. } | StoreBackupError::Worker(_) => AnswerKind::Internal,
        _ => AnswerKind::BadRequest,
    };
    ErrorAnswer::new(kind, message)
}

impl Error {
    /// The answer of an operation whose every failure is the node's own: a
    /// listing, which asks nothing a caller could get wrong. A call that
    /// requires node access control while it is off is refused as such: only
    /// a peer's call is marked to, and its refusal is not the node's fault.
    pub fn internal_answer(&self) -> ErrorAnswer {
        match self {
            Self::DevelopmentModeRequired(_) => self.into(),
            _ => ErrorAnswer::new(AnswerKind::Internal, self.to_string()),
        }
    }
}
