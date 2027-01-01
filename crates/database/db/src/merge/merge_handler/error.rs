//! Error types for database merge operations.

use cid::Cid;
use defra_core::merge::MergeErrorDisposition;

/// A rejected history attempt and the exact cursor incarnation it observed.
#[derive(Debug, thiserror::Error)]
#[error("history {root} rejected: {reason}")]
pub struct HistoryRejection {
    pub(super) root: Cid,
    pub(super) context: [u8; 32],
    pub(super) generation: [u8; 16],
    pub(super) reason: String,
    /// A restore's own refusal (`MergeError::is_restore_refusal`), handed
    /// back once the history is cleaned up so the import stops with it.
    pub(super) refusal: Option<Box<MergeError>>,
}

/// Error type for database merge operations.
#[derive(Debug, thiserror::Error)]
pub enum MergeError {
    /// Failed to decode block from DAG-CBOR.
    #[error("block decode failed: {0}")]
    BlockDecode(String),

    /// Unsupported CRDT delta type.
    #[error("unsupported delta type: {0}")]
    UnsupportedDelta(String),

    /// Missing metadata during non-recovery operation.
    #[error("missing metadata: {0}")]
    MissingMetadata(String),

    /// Explicit replay authorization does not apply to the supplied block.
    #[error("invalid explicit replay authorization: {0}")]
    InvalidReplayAuthorization(String),

    /// The durable replicator configuration could not be decoded.
    #[cfg(feature = "p2p")]
    #[error("replicator grant: {0}")]
    ReplicatorGrant(#[source] p2p::Error),

    /// The complete ACP hook input could not be encoded for memoization.
    #[error("ACP fallback input: {0}")]
    GrantInputEncode(#[source] serde_json::Error),

    /// CRDT merge failed.
    #[error("merge failed: {0}")]
    MergeFailed(String),

    /// The document ACP provider could not register a signed genesis.
    #[error("merge failed: {0}")]
    SignedGenesisRegistration(#[source] crate::Error),

    /// A merge would change an `@immutable` field. This is a deterministic
    /// rejection of the block's content, not a transient failure: the offending
    /// block must be marked terminal (skipped) so it is not retried forever.
    #[error("immutable field rejected: {0}")]
    ImmutableFieldChanged(String),

    /// A merge would violate a unique-index constraint. Like
    /// `ImmutableFieldChanged`, this is a deterministic rejection of the
    /// block's content (the same document content will violate the same
    /// constraint on every replay), not a transient failure.
    #[error("unique constraint violation during merge: {0}")]
    UniqueConstraintViolation(String),

    /// A peer sent a chunk write that no local write could have made.
    #[error("chunk rejected: {0}")]
    ChunkRejected(String),

    /// A peer's chunk create or delete this node drops. The attempt is
    /// discarded so nothing it mapped stays, and the merge reports a skip.
    #[error("{0}")]
    DroppedChunk(String),

    /// A single-block `_in_txn` merge rejected its content after staging
    /// writes; the enclosing attempt is discarded and the original reason is
    /// returned as the merge outcome.
    #[error("{0}")]
    RetryRejected(String),

    /// Database error.
    #[error("database error: {0}")]
    Database(#[source] crate::error::Error),

    /// Storage error.
    #[error("storage error: {0}")]
    Storage(String),

    /// The node holds no encryption block for the key a field block names:
    /// a storage error whose cause is known, so a restore can tell a key the
    /// backup did not deliver from a failure to read or decrypt.
    #[error("storage error: Encryption block {0} not found")]
    EncryptionBlockNotFound(Cid),

    /// KMS lookup or authorization error.
    #[error("KMS error: {0}")]
    Kms(#[from] kms::Error),

    /// The current merge attempt needs this DEK from KMS. The retry driver
    /// resolves it outside the engine attempt and starts a fresh attempt.
    #[error("merge requires prepared encryption key for {0}")]
    NeedsDecryptionKey(Cid),

    /// The batch retry driver needs this block's DEK resolved outside the
    /// engine-owned attempt. The index selects its exact authorization context.
    #[error(
        "batch merge requires prepared encryption key for block {block_index}: {encryption_cid}"
    )]
    NeedsBatchDecryptionKey {
        block_index: usize,
        encryption_cid: Cid,
    },

    /// The current merge attempt needs an external prepared input (e.g. a
    /// replacement embedding vector for a late old-generation chunk). The retry
    /// driver resolves it outside the engine attempt and starts a fresh attempt.
    #[error("merge requires prepared input")]
    NeedsInput(query::prepared::PreparedInputRequest),

    /// The current transaction ends before remote ACP fallback is fetched.
    #[error("merge requires prepared ACP fallback")]
    NeedsGrantInput(Box<super::grant_input::GrantInput>),

    /// Every ACP fallback one pass over a batch found missing, at most one
    /// per block. The batch retry driver answers them together.
    #[error("batch merge requires {} prepared ACP fallbacks", .0.len())]
    NeedsBatchGrantInput(Vec<super::grant_input::GrantInput>),

    /// Block signature verification failed — block MUST be rejected.
    #[error("block signature verification failed for cid={cid}: {reason}")]
    SignatureVerificationFailed { cid: Cid, reason: String },

    /// The caller must discard its shared transaction and resume per root.
    #[error("history requires a resumable merge turn")]
    HistoryRequired,

    /// Discard the data attempt before recording a history's rejection.
    #[error(transparent)]
    HistoryAborted(Box<HistoryRejection>),

    /// Every merge admission slot stayed taken until the wait's deadline.
    /// Nothing of the block was applied; its delivery retries later.
    #[error("merge admission timed out: the node is at its merge capacity; try again")]
    AdmissionTimedOut,

    /// A block claims the reserved priority `u64::MAX`: no head can extend it,
    /// so accepting it would make the document permanently unwritable.
    #[error("block priority u64::MAX has no successor")]
    UnadvanceablePriority,

    /// DAG traversal depth limit exceeded.
    ///
    /// A maliciously crafted deeply-nested DAG could otherwise consume unbounded resources.
    #[error("DAG merge depth limit exceeded at cid={cid} depth={depth}")]
    DepthExceeded {
        /// CID that triggered the depth check.
        cid: Cid,
        /// Depth at which the limit was hit.
        depth: usize,
    },

    /// A restore merged a composite whose encrypted field the node cannot
    /// decrypt: the backup did not deliver the field's key before the block
    /// that needs it. A restore stops on it instead of skipping the field
    /// (`defra.backup.car.import.missing_key`); a peer's merge never meets it.
    #[error("backup is missing the encryption key for document {doc_id}")]
    RestoreKeyMissing {
        /// The document whose field could not be decrypted.
        doc_id: String,
    },

    /// A restore merged a head whose ancestry resolves to another document
    /// than the one its backup record names, or a document's head a
    /// collection record names: the record would have the head judged as
    /// the wrong document's (`defra.backup.car.import.populated`).
    #[error("backup record for document {claimed:?} names a head of document {resolved}")]
    RestoreForeignHead {
        /// The document the backup record names; empty for a collection
        /// record.
        claimed: String,
        /// The document the head's ancestry resolves to.
        resolved: String,
    },

    /// A restore reached a composite whose parent the node does not hold:
    /// the backup left out part of the history, which a peer's merge would
    /// fetch and a restore has nowhere to fetch from
    /// (`defra.backup.car.import.integrity`). The composite naming the
    /// parent, then the parent; boxed to keep the error small.
    #[error("backup block {} names {}, which is not in the backup", .0.0, .0.1)]
    RestoreMissingParent(Box<(Cid, Cid)>),

    /// A backup import's merge, in its own transaction, found the caller may
    /// no longer import: a `backup-import` permission revoked while the
    /// import runs (`defra.backup.car.import`). It carries the refusal a
    /// refused import gives, so the caller sees that error and not a merge's
    /// rendering of it.
    #[error("not authorized to perform operation. Permission: {0}")]
    ImportRefused(String),

    /// The `backup-import` check itself failed for a reason other than a
    /// refusal: a node without development mode, a storage or ACP failure.
    /// It keeps that error's identity rather than being reported as a
    /// refusal the caller never got.
    #[error("the import's permission check failed: {0}")]
    ImportCheckFailed(#[source] crate::error::Error),
}

impl MergeError {
    /// A refusal a restore reports as itself, the backup's own error, not as
    /// a rejected block (`defra.backup.car.import.missing_key`,
    /// `defra.backup.car.import.populated`,
    /// `defra.backup.car.import.integrity`).
    pub(crate) fn is_restore_refusal(&self) -> bool {
        matches!(
            self,
            Self::RestoreKeyMissing { .. }
                | Self::RestoreForeignHead { .. }
                | Self::RestoreMissingParent(_)
        )
    }

    /// The refusal of an import whose caller may no longer import, as the
    /// import's own error; any other failure of the same check keeps its own
    /// identity and is not reported as a refusal.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn import_refused(error: crate::Error) -> Self {
        match error {
            crate::Error::NotAuthorized { permission } => Self::ImportRefused(permission),
            error => Self::ImportCheckFailed(error),
        }
    }

    pub(crate) fn from_storage_boundary(error: crate::Error) -> Self {
        match error {
            crate::Error::Storage(source) | crate::Error::SeArtifactStorage(source) => {
                Self::Storage(source.to_string())
            }
            other => Self::Database(other),
        }
    }

    /// Construct a `DepthExceeded` error.
    pub(crate) fn depth_exceeded(cid: &Cid, depth: usize) -> Self {
        MergeError::DepthExceeded { cid: *cid, depth }
    }

    /// Whether a parked block's replay failed for a reason of the block's
    /// own, so the block fails and the replay goes on. A store error keeps
    /// its class through the database and index errors that wrap it, and
    /// stops the replay until the next build; a key this node does not hold
    /// leaves the block parked ([`MergeError::needs_key`]).
    pub fn fails_block(&self) -> bool {
        match self {
            MergeError::Storage(_)
            | MergeError::EncryptionBlockNotFound(_)
            | MergeError::AdmissionTimedOut => false,
            MergeError::Database(error) => !matches!(
                error,
                crate::error::Error::Storage(_)
                    | crate::error::Error::SeArtifactStorage(_)
                    | crate::error::Error::Datastore(_)
            ),
            error => !error.needs_key(),
        }
    }

    /// Whether merging a block needs a key this node does not hold: a parked
    /// block stays parked, and the rest of the replay goes on.
    pub fn needs_key(&self) -> bool {
        matches!(
            self,
            MergeError::Kms(_)
                | MergeError::NeedsDecryptionKey(_)
                | MergeError::NeedsBatchDecryptionKey { .. }
        )
    }

    /// Classify failures that cannot change while replaying the same block.
    pub(crate) fn disposition(&self) -> MergeErrorDisposition {
        match self {
            Self::BlockDecode(_)
            | Self::UnsupportedDelta(_)
            | Self::InvalidReplayAuthorization(_)
            | Self::ImmutableFieldChanged(_)
            | Self::UniqueConstraintViolation(_)
            | Self::ChunkRejected(_)
            | Self::RetryRejected(_)
            | Self::SignatureVerificationFailed { .. }
            | Self::UnadvanceablePriority
            | Self::DepthExceeded { .. }
            | Self::RestoreKeyMissing { .. }
            | Self::RestoreForeignHead { .. }
            | Self::RestoreMissingParent(_) => MergeErrorDisposition::Terminal,
            // A revocation stops the import, not this one block: a later
            // attempt of the same import must still be refused, and the
            // caller must see the refusal itself.
            Self::ImportRefused(_) | Self::ImportCheckFailed(_) => MergeErrorDisposition::Retryable,
            #[cfg(feature = "p2p")]
            Self::ReplicatorGrant(_) => MergeErrorDisposition::Retryable,
            Self::MissingMetadata(_)
            | Self::DroppedChunk(_)
            | Self::MergeFailed(_)
            | Self::SignedGenesisRegistration(_)
            | Self::GrantInputEncode(_)
            | Self::Database(_)
            | Self::Storage(_)
            | Self::EncryptionBlockNotFound(_)
            | Self::Kms(_)
            | Self::NeedsDecryptionKey(_)
            | Self::NeedsBatchDecryptionKey { .. }
            | Self::NeedsInput(_)
            | Self::NeedsGrantInput(_)
            | Self::NeedsBatchGrantInput(_)
            | Self::HistoryRequired
            | Self::HistoryAborted(_)
            | Self::AdmissionTimedOut => MergeErrorDisposition::Retryable,
        }
    }
}

/// A merge the worker pool could not run (it was shutting down, or the task
/// panicked) stays retryable: nothing of it was applied. A panic does not
/// establish that the block is invalid, so retaining the retry preserves the
/// merge obligation even when the underlying failure needs investigation.
impl From<workers::Error> for MergeError {
    fn from(error: workers::Error) -> Self {
        match error {
            workers::Error::TimedOut => MergeError::AdmissionTimedOut,
            error => MergeError::Storage(error.report("merge").to_string()),
        }
    }
}

impl From<crate::Error> for MergeError {
    fn from(error: crate::Error) -> Self {
        match error {
            crate::Error::Merge(error) => *error,
            error => Self::Database(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A storage failure that a sync query's registry read reports keeps its
    /// class at the database boundary: a conflict stays a conflict, and a
    /// parked block whose replay met it stays parked instead of failing.
    #[test]
    fn a_sync_query_storage_failure_keeps_its_class() {
        let wrapped = [
            crate::sync_query::Error::Storage(storage::Error::TxnConflict),
            crate::sync_query::Error::Datastore(datastore::Error::Storage(
                storage::Error::TxnConflict,
            )),
            crate::sync_query::Error::Owed(crate::owed::Error::Storage(
                storage::Error::TxnConflict,
            )),
            crate::sync_query::Error::Owed(crate::owed::Error::Datastore(
                datastore::Error::Storage(storage::Error::TxnConflict),
            )),
        ];
        for source in wrapped {
            let error = crate::Error::from(source);
            assert!(
                error.is_txn_conflict(),
                "a sync query storage failure lost its conflict class: {error:?}"
            );
            let parked = MergeError::from_storage_boundary(error);
            assert!(
                !parked.fails_block(),
                "a transient storage failure failed the block: {parked}"
            );
        }
    }

    /// A storage failure of the owed log a sync query reads is the database's
    /// own storage failure, not a sync query error that hides it.
    #[test]
    fn an_owed_log_storage_failure_is_a_database_storage_failure() {
        let error = crate::Error::from(crate::sync_query::Error::Owed(
            crate::owed::Error::Storage(storage::Error::TxnConflict),
        ));
        assert!(
            matches!(error, crate::Error::Storage(storage::Error::TxnConflict)),
            "an owed log failure stayed wrapped: {error:?}"
        );
        assert!(error.is_txn_conflict());
    }

    /// A datastore that ran out of conflict retries inside a sync query is
    /// the database's exhausted-retry failure, and it keeps a parked block
    /// parked.
    #[test]
    fn a_sync_query_exhausted_retry_keeps_its_class() {
        let conflict = storage::corekv::TransactionConflict {
            access: regolith::Access::ReadForUpdate,
            winning_write: regolith::WriteKind::Delete,
            observed_seq: 4,
            latest_seq: 9,
        };
        let error = crate::Error::from(crate::sync_query::Error::from(
            datastore::Error::Exhausted(conflict),
        ));
        assert!(
            error.is_txn_retry_exhausted(),
            "an exhausted datastore retry lost its class: {error:?}"
        );
        let parked = MergeError::from_storage_boundary(error);
        assert!(
            !parked.fails_block(),
            "an exhausted retry failed the block: {parked}"
        );
    }

    /// A `backup-import` check that failed for a reason other than a
    /// refusal is not reported as one: a node without development mode keeps
    /// its own error, so a caller is not told it lacked a permission it
    /// never needed.
    #[test]
    fn a_permission_check_that_failed_otherwise_is_not_a_refusal() {
        let failed = MergeError::import_refused(crate::Error::DevelopmentModeRequired(
            crate::database::DevelopmentOperation::BackupImport,
        ));
        assert!(
            matches!(failed, MergeError::ImportCheckFailed(_)),
            "a development-mode refusal was reported as a refusal: {failed}"
        );
        assert!(
            !failed.to_string().contains("not authorized"),
            "the check's own failure renders as a refusal: {failed}"
        );
        // A real refusal keeps its identity, and the error a refused import
        // gives.
        let refused = MergeError::import_refused(crate::Error::NotAuthorized {
            permission: "backup-import".into(),
        });
        assert_eq!(
            refused.to_string(),
            "not authorized to perform operation. Permission: backup-import"
        );
    }

    #[test]
    fn a_reserved_priority_is_terminal_and_fails_the_block() {
        let error = MergeError::UnadvanceablePriority;

        assert_eq!(
            error.to_string(),
            "block priority u64::MAX has no successor"
        );
        assert_eq!(error.disposition(), MergeErrorDisposition::Terminal);
        assert!(error.fails_block());
    }

    #[test]
    fn a_shutdown_merge_reports_a_retry_without_pool_details() {
        let error = MergeError::from(workers::Error::ShutDown);

        assert_eq!(
            error.to_string(),
            "storage error: the node is shutting down; try again"
        );
        assert_eq!(error.disposition(), MergeErrorDisposition::Retryable);
    }

    #[test]
    fn a_timed_out_admission_is_a_typed_retry_that_keeps_a_parked_block() {
        let error = MergeError::from(workers::Error::TimedOut);

        assert!(matches!(error, MergeError::AdmissionTimedOut));
        assert_eq!(
            error.to_string(),
            "merge admission timed out: the node is at its merge capacity; try again"
        );
        assert_eq!(error.disposition(), MergeErrorDisposition::Retryable);
        assert!(!error.fails_block());
    }

    #[test]
    fn a_panicked_merge_reports_an_internal_error_without_task_details() {
        let error = MergeError::from(workers::Error::Panicked {
            task: "merge",
            message: "secret".into(),
        });

        assert_eq!(
            error.to_string(),
            "storage error: the request failed on an internal error; see the node's log"
        );
        assert!(!error.to_string().contains("secret"));
        assert_eq!(error.disposition(), MergeErrorDisposition::Retryable);
    }
}
