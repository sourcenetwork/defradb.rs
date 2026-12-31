use thiserror::Error;

/// Errors that can occur in the database layer.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("signature verification failed")]
    SignatureVerification(#[source] crypto::Error),
    #[error(
        "compiled query cache size must be at least {} bytes; turn compiled queries off instead",
        crate::compiled_queries::MIN_CACHE_BYTES
    )]
    CompiledQueryCacheTooSmall,
    #[error("compiled query cache directory could not be created: {0}")]
    CompiledQueryCacheDir(#[source] std::io::Error),
    #[error("compiled query cache keys could not be derived from the store key")]
    CompiledQueryKey(#[source] crypto::Error),
    #[error("compiled queries could not be read back from disk")]
    CompiledQueryRecovery(#[source] workers::Error),
    #[error("{0}")]
    ChunkMerge(#[from] crate::chunk::guard::ChunkMergeError),
    #[error("{0}")]
    CreateGate(#[from] crate::collection::create_gate::CreateGateError),
    #[error("Failed to read previous block {head}: {source}")]
    ReadPreviousBlock {
        head: Box<cid::Cid>,
        source: datastore::Error,
    },
    #[error("Previous block {0} not found")]
    PreviousBlockNotFound(cid::Cid),
    #[error("Failed to decode previous block {head}: {source}")]
    DecodePreviousBlock {
        head: Box<cid::Cid>,
        source: defra_core::Error,
    },

    #[error("{0}")]
    Merge(#[source] Box<crate::merge::MergeError>),
    #[cfg(feature = "p2p")]
    #[error("{0}")]
    ReplayPush(#[from] crate::merge::push_docs_replay::ReplayPushSendError),
    #[error(transparent)]
    AddCollection(#[from] crate::AddCollectionError),
    #[error(transparent)]
    SyncQuery(crate::sync_query::Error),
    #[error(transparent)]
    Backup(#[from] crate::backup::BackupError),
    #[error(transparent)]
    Block(#[from] crate::block::BlockError),
    #[error(transparent)]
    View(Box<crate::ViewError>),
    #[error(transparent)]
    Truncate(Box<crate::TruncateError>),
    #[error(transparent)]
    EmbeddingConfig(#[from] crate::search::embedding::MissingEmbeddingConfig),
    #[error("{0}")]
    /// A query API keeps its original display at the owning DB boundary.
    QueryBoundary(#[source] query::error::QueryError),
    #[error("{0}")]
    SeArtifactStorage(#[source] storage::corekv::Error),
    #[error(transparent)]
    SeArtifactDeserialize(#[from] crate::merge::se::receiver::DeserializeError),
    #[error(transparent)]
    SeArtifactValidation(#[from] crate::merge::se::validate::ValidationError),
    #[error("{0}")]
    DocumentAcp(#[source] acp::Error),
    #[error(transparent)]
    DocAcp(#[from] Box<crate::DocAcpError>),
    #[error(transparent)]
    EncryptedIndex(Box<crate::EncryptedIndexError>),
    #[error(transparent)]
    ClientCreate(#[from] crate::block::builder::ClientCreateError),
    #[error(transparent)]
    ClientDelete(#[from] crate::block::builder::ClientDeleteError),
    #[error(transparent)]
    ClientUpdate(#[from] crate::block::builder::ClientUpdateError),
    #[error(transparent)]
    VerifiedMutation(#[from] crate::block::builder::VerifiedMutationError),
    #[error(transparent)]
    ClientSigning(#[from] crate::stream::signing::ClientSigningError),
    #[error(transparent)]
    StreamFrame(#[from] crate::stream::FrameError),

    #[error(
        "transaction owner context cannot be used for database projection; create the transaction through DB::new_txn"
    )]
    ForeignProjectionOwner,
    #[error(transparent)]
    Embedding(inputs::embeddings::EmbeddingCallError),
    #[error(transparent)]
    EmbeddingCall(#[from] inputs::Error),
    #[error(transparent)]
    Worker(#[from] workers::Error),
    #[error(transparent)]
    Nac(#[from] crate::nac::error::Error),
    #[error(transparent)]
    DacPolicy(Box<crate::DacPolicyError>),
    #[error(transparent)]
    NodeAcp(Box<crate::NodeAcpError>),
    #[error("storage error: {0}")]
    Storage(#[from] storage::Error),

    #[error("datastore error: {0}")]
    Datastore(#[source] datastore::Error),

    #[error("schema error: {0}")]
    Schema(schema::SchemaError),

    #[error(transparent)]
    SchemaValidation(schema::SchemaError),

    #[error("invalid patch: {0}")]
    InvalidSchemaPatch(#[source] schema::SchemaError),

    #[error("document error: {0}")]
    Document(#[from] document::Error),

    #[error("the database open did not run on its worker pool: {0}")]
    OpenOffPool(#[source] workers::Error),

    #[error(transparent)]
    Crdt(crdt::Error),

    /// Go's `newErrMalformedPending`.
    #[error("malformed vector pending entry. NodeID: {node}, Length: {length}")]
    MalformedVectorPending { node: u64, length: usize },

    /// Go's `newErrUnknownPendingOp`.
    #[error("unknown vector pending entry op. NodeID: {node}, Op: {op}")]
    UnknownVectorPendingOp { node: u64, op: u8 },

    #[error("failed to deserialize document at key {key:?}: {source}")]
    DocumentAtKey {
        key: String,
        source: document::Error,
    },

    #[error(
        "this store holds values of the custom CRDT type `{crdt}`, which this node does not \
         register: register it with `NodeBuilder::with_crdt` before opening the store"
    )]
    UnregisteredStoredCrdt { crdt: String },

    #[error("collection '{0}' not found")]
    CollectionNotFound(String),

    /// A history prune runs each document in a transaction of its own, so an
    /// explicit transaction cannot hold it.
    #[error("history prune cannot run in a transaction")]
    HistoryPruneInTransaction,

    /// A versioned read reached a commit a history prune deleted, so the
    /// version cannot be rebuilt.
    #[error(
        "document {doc_id} cannot be read at a commit: its history was pruned to the \
         collection's @retention depth (commit {cid} is gone); read it without a cid"
    )]
    HistoryPruned { doc_id: String, cid: String },

    #[error("collection not found. collection version: {0}")]
    CollectionVersionNotFound(String),

    /// No index of `collection` has the name `index`, in Go's words
    /// (`NewErrIndexWithNameDoesNotExists`), so every surface and handle
    /// answers a missing index alike.
    #[error("index with name doesn't exists. Name: {index}")]
    IndexNotFound { collection: String, index: String },

    /// A new index would repeat the definition of the index named here, which
    /// Go copies under a numbered name instead.
    #[error("index with the same definition already exists. Name: {0}")]
    IndexDefinitionExists(String),

    /// Go's `NewErrEncryptedIndexOnNonExistentField`.
    #[error("encrypted index on non-existent field. Field: {0}")]
    EncryptedIndexFieldMissing(String),

    /// Go's `NewErrEncryptedIndexAlreadyExists`.
    #[error("encrypted index already exists on this field. Field: {0}")]
    EncryptedIndexExists(String),

    /// Go's `NewErrEncryptedIndexDoesNotExist`.
    #[error("encrypted index does not exist on this field. Field: {0}")]
    EncryptedIndexMissing(String),

    #[error("collection version ID can't be empty")]
    CollectionVersionIDEmpty,

    #[error(
        "collection version {version_id} binds policy {policy_cid}, which this node does not hold: \
         a synced definition carries the policy by CID only, so activating it would serve the \
         collection with no policy"
    )]
    CollectionVersionPolicyNotHeld {
        version_id: String,
        policy_cid: String,
    },

    #[error("collection already exists. Name: {0}")]
    CollectionAlreadyExists(String),

    /// End a patch attempt to prepare IDs outside the retried transaction.
    #[error("patch requires a reservation of {0} collection roots")]
    NeedsCollectionRoots(usize),

    #[error("invalid patch: {0}")]
    InvalidPatch(String),

    /// A collection to delete still holds documents.
    #[error("invalid patch: cannot delete a collection that has documents, first delete the documents and then delete the version")]
    CollectionHasDocuments,

    /// A collection to delete is still the target of another field.
    #[error("invalid patch: cannot remove a collection while another field references it")]
    CollectionReferenced,

    #[error("document not found: {0}")]
    DocumentNotFound(String),

    #[error("invalid document: {0}")]
    InvalidDocument(String),

    /// A write gave a field that cannot be null a null value. Names the field,
    /// never the value.
    #[error("invalid document: null value provided for non-nillable field. Name: {name}")]
    NullForNonNillable { name: String },

    /// A write gave a field that cannot be null no value at all. Names the field.
    #[error("invalid document: value not provided for non-nillable field. Name: {name}")]
    MissingForNonNillable { name: String },

    /// Names the writer and its values, never the document holding the value,
    /// which the writer may not be allowed to read.
    #[error("can not index a doc's field(s) that violates unique index. DocID: {doc_id}{fields}")]
    UniqueViolation { doc_id: String, fields: String },

    #[error("failed to update index: {source}. IndexName: {index}")]
    UpdateIndex { index: String, source: Box<Error> },

    #[error("vector index entry point {entry_point} is not in the store")]
    VectorEntryPointNotFound { entry_point: u64 },

    /// A write that would add a pending document to a deferred vector index
    /// whose `pendingLimit` the pending set it sees has reached. It succeeds
    /// once the drain has applied enough of the set.
    #[error("deferred vector index pending limit reached. Index: {index}, Limit: {limit}")]
    DeferredVectorPendingLimit { index: String, limit: u64 },

    #[error("invalid document: {0}")]
    VectorDimensionMismatch(#[from] crate::index::error::VectorDimensionMismatch),

    #[error("DiskANN code of node {id} is {got} bytes, the index's codes are {expected}")]
    DiskAnnCodeLength {
        id: u64,
        expected: usize,
        got: usize,
    },

    #[error("deferred index {index_id} of collection '{collection}' did not drain: {source}")]
    DeferredDrain {
        collection: String,
        index_id: u32,
        source: Box<Error>,
    },

    #[error("document {doc}: {source}")]
    DeferredDrainDocument { doc: String, source: Box<Error> },

    #[error("DiskANN resident codes outgrow a u32 slot at node {id}")]
    DiskAnnCodeSlots { id: u64 },

    /// A rebuild that cannot fill a unique index because two documents
    /// now have the same value after a migration.
    #[error("can not index a doc's field(s) that violates unique index. DocID: {doc_id}{fields}")]
    RebuildUniqueViolation {
        index_id: u32,
        doc_id: String,
        fields: String,
    },

    #[error("invalid collection name: {0}")]
    InvalidCollectionName(String),

    #[error("database is closed")]
    DatabaseClosed,

    #[error(
        "store index format {stored:?} is not readable by this node's format {current}: open it \
         with the node version that wrote it"
    )]
    UnsupportedIndexFormat { stored: Option<u32>, current: u32 },

    #[error("the database has no network runtime: set one before P2P work")]
    NetworkNotSet,

    #[error("action already in progress. CollectionID: {collection_id}, Action: {action}")]
    ActionInProgress { collection_id: String, action: u16 },

    #[error("transaction not active")]
    TxnNotActive,

    #[error("an open reader, writer or iterator still holds the transaction")]
    TxnInUse,

    #[error("a failed statement could not be undone: the transaction can only be discarded")]
    TxnStatementNotUndone,

    #[error("explicit transaction must use force_commit/force_discard")]
    ExplicitTxnMustUseForce,

    /// A document owner a provider that cannot join the transaction told it
    /// was not confirmed at commit: a conflict, and nothing was committed.
    #[error(transparent)]
    OwnerChanged(#[from] query::txn::OwnerChanged),

    #[error("serialization error: {0}")]
    Serialization(String),

    #[error("{context}: {source}")]
    CollectionSchemaJson {
        context: String,
        source: serde_json::Error,
    },

    #[error("{context}: {source}")]
    LensConfigJson {
        context: String,
        source: serde_json::Error,
    },

    #[error("{context}: {source}")]
    TextDecode {
        context: String,
        source: std::string::FromUtf8Error,
    },

    #[cfg(feature = "p2p")]
    #[error("{context}: {source}")]
    ReplicationRetryTransport {
        context: String,
        #[source]
        source: p2p::Error,
    },

    #[cfg(feature = "p2p")]
    #[error("{0}")]
    ReplicationRetryFilter(#[source] Box<crate::merge::push_docs::FollowError>),

    #[cfg(feature = "p2p")]
    #[error("{source} (parent {parent} of chunk {chunk})")]
    ReplicationRetryParent {
        parent: String,
        chunk: String,
        source: Box<Error>,
    },

    #[error("query error: {0}")]
    Query(#[from] query::error::QueryError),

    #[error(transparent)]
    Transaction(query::QueryError),

    #[error("transaction not found: {0}")]
    TransactionNotFound(String),

    #[error("transaction registry lock poisoned: {0}")]
    LockPoisoned(String),

    #[error(
        "cache update failed after successful commit for collection '{0}' - call reload_cache() or restart to recover"
    )]
    CacheUpdateFailedAfterCommit(String),

    #[error("{0}")]
    Other(String),

    /// An admin change to a chunk collection, which follows its parent.
    #[error(
        "{collection} holds the chunks of {parent}.{field} and is changed only through {parent}"
    )]
    ChunkCollection {
        collection: String,
        parent: String,
        field: String,
    },

    /// A version whose `@chunk` settings no schema could declare or keep.
    #[error(transparent)]
    ChunkSettings(#[from] schema::ChunkSettingsError),

    /// A `@chunk` field's definition names splitting rules this node lacks.
    #[error("cannot cut or check the chunks of {field}: {source}")]
    UnknownSplitterVersion {
        field: String,
        source: chunk_split::Error,
    },

    /// A `@chunk` field's definition names a cutter this node lacks.
    #[error("cannot cut or check the chunks of {field}: {source}")]
    UnknownCutter {
        field: String,
        source: chunk_split::Error,
    },

    /// A `@chunk` cutter returned a chunk whose hash is not its text's.
    #[error("@chunk cutter for {field} returned a chunk whose hash {hash} is not its text's")]
    CutterMisreportedHash { field: String, hash: String },

    /// A view names a lens transform CID with no committed lens config.
    #[error("lens CID not found: {0}")]
    ViewTransformMissing(String),

    #[error("refresh materialized views error: {0}")]
    ViewBuild(#[source] Box<Error>),

    #[error("bootstrap downsample collections error: {0}")]
    ViewBootstrap(#[source] Box<Error>),

    #[doc(hidden)]
    #[error("view collection requires external ACP registration")]
    ViewCollectionAcpInput(crate::txn::ViewAcpRegistrationInput),

    #[doc(hidden)]
    #[error("view collection requires refresh action registration")]
    ViewRefreshActionInput(Vec<String>),

    #[doc(hidden)]
    #[error("view ACP cleanup is in progress; retry the transaction after cleanup completes")]
    ViewCollectionAcpCleanup(Vec<String>),

    #[error("invalid downsample definition: {0}")]
    InvalidViewDownsample(#[source] Box<Error>),

    #[error("unsafe policy transition blocked: {0}")]
    UnsafePolicyTransition(String),

    #[error("acp error: {0}")]
    Acp(String),

    #[error("not authorized to perform operation. Permission: {permission}")]
    NotAuthorized { permission: String },

    #[error("lens error: {0}")]
    Lens(String),

    /// The operation is served only in development mode.
    #[error("{}", .0.refusal())]
    DevelopmentModeRequired(crate::database::DevelopmentOperation),
}

impl From<crate::DacPolicyError> for Error {
    fn from(error: crate::DacPolicyError) -> Self {
        match error {
            crate::DacPolicyError::Db(source) => source,
            source => Self::DacPolicy(Box::new(source)),
        }
    }
}

/// A storage failure a sync query reports is the database's own storage
/// failure, so the classifiers that read `Storage` and `Datastore` (conflict,
/// retry, full disk, may-have-committed) see it.
impl From<crate::sync_query::Error> for Error {
    fn from(error: crate::sync_query::Error) -> Self {
        match error {
            crate::sync_query::Error::Storage(source) => Self::Storage(source),
            crate::sync_query::Error::Datastore(source) => Self::from(source),
            crate::sync_query::Error::Owed(crate::owed::Error::Storage(source)) => {
                Self::Storage(source)
            }
            crate::sync_query::Error::Owed(crate::owed::Error::Datastore(source)) => {
                Self::from(source)
            }
            source => Self::SyncQuery(source),
        }
    }
}

impl From<crate::ViewError> for Error {
    fn from(error: crate::ViewError) -> Self {
        match error {
            crate::ViewError::Db(source) => source,
            source => Self::View(Box::new(source)),
        }
    }
}

impl From<crate::NodeAcpError> for Error {
    fn from(error: crate::NodeAcpError) -> Self {
        match error {
            crate::NodeAcpError::Db(source) => source,
            crate::NodeAcpError::Nac(source) => Self::Nac(source),
            source => Self::NodeAcp(Box::new(source)),
        }
    }
}

impl From<schema::SchemaError> for Error {
    fn from(error: schema::SchemaError) -> Self {
        match error {
            schema::SchemaError::ChunkSettings(cause) => Self::ChunkSettings(*cause),
            cause => Self::Schema(cause),
        }
    }
}

impl From<acp::Error> for Error {
    fn from(err: acp::Error) -> Self {
        Error::Acp(err.to_string())
    }
}

impl From<lens::Error> for Error {
    fn from(err: lens::Error) -> Self {
        Error::Lens(err.to_string())
    }
}

impl From<crdt::Error> for Error {
    fn from(error: crdt::Error) -> Self {
        match error {
            crdt::Error::Stored(cause) => Self::Document(cause),
            cause => Self::Crdt(cause),
        }
    }
}

impl Error {
    pub fn other(message: impl Into<String>) -> Self {
        Self::Other(message.into())
    }

    pub fn is_txn_retry_exhausted(&self) -> bool {
        matches!(
            self,
            Error::Storage(storage::corekv::Error::TxnRetryExhausted(_))
                | Error::SeArtifactStorage(storage::corekv::Error::TxnRetryExhausted(_))
        ) || matches!(
            self,
            Error::Datastore(datastore::Error::Storage(
                storage::corekv::Error::TxnRetryExhausted(_)
            ))
        ) || matches!(
            self.transaction_storage(),
            Some(storage::Error::TxnRetryExhausted(_))
        ) || matches!(
            self,
            Self::QueryBoundary(query::QueryError::TransactionRetryExhausted(_))
        )
    }

    pub fn is_txn_conflict(&self) -> bool {
        matches!(self, Error::OwnerChanged(_))
            || matches!(self, Error::Storage(source) | Error::SeArtifactStorage(source) if source.is_txn_conflict())
            || matches!(
                self,
                Error::Datastore(datastore::Error::Storage(source))
                    if source.is_txn_conflict()
            )
            || self
                .transaction_storage()
                .is_some_and(storage::Error::is_txn_conflict)
            || matches!(
                self,
                Self::Transaction(query::QueryError::Transaction(
                    query::TransactionError::Conflict(_)
                )) | Self::QueryBoundary(query::QueryError::TransactionConflict(_))
                    | Self::QueryBoundary(query::QueryError::Transaction(
                        query::TransactionError::Conflict(_)
                    ))
            )
    }

    pub fn is_unique_constraint_violation(&self) -> bool {
        matches!(self, Error::Storage(source) | Error::SeArtifactStorage(source) if source.is_unique_constraint_violation())
            || matches!(
                self,
                Error::UniqueViolation { .. } | Error::RebuildUniqueViolation { .. }
            )
            || matches!(self, Error::UpdateIndex { source, .. } if source.is_unique_constraint_violation())
            || self
                .transaction_storage()
                .is_some_and(storage::Error::is_unique_constraint_violation)
    }

    /// Whether a failed log sync latched the write-ahead log, through any of
    /// the wrappers the database reports storage through.
    pub fn is_wal_latched(&self) -> bool {
        matches!(
            self,
            Self::Storage(storage::Error::WalLatched(_))
                | Self::SeArtifactStorage(storage::corekv::Error::WalLatched(_))
                | Self::Datastore(datastore::Error::Storage(storage::Error::WalLatched(_)))
        )
    }

    pub fn is_storage_full(&self) -> bool {
        match self {
            Self::Storage(source)
            | Self::SeArtifactStorage(source)
            | Self::Datastore(datastore::Error::Storage(source)) => source.is_storage_full(),
            Self::Backup(error) => error.is_storage_full(),
            _ => self
                .transaction_storage()
                .is_some_and(storage::Error::is_storage_full),
        }
    }

    fn transaction_storage(&self) -> Option<&storage::Error> {
        match self {
            Self::Transaction(query::QueryError::Storage(source))
            | Self::QueryBoundary(query::QueryError::Storage(source))
            | Self::QueryBoundary(query::QueryError::Transaction(
                query::TransactionError::Storage(source),
            ))
            | Self::Transaction(query::QueryError::Transaction(
                query::TransactionError::Storage(source),
            )) => Some(source),
            _ => None,
        }
    }

    pub fn document_at_key(key: &[u8], source: document::Error) -> Self {
        Self::DocumentAtKey {
            key: String::from_utf8_lossy(key).into_owned(),
            source,
        }
    }

    pub fn crdt_at_key(key: &[u8], source: crdt::Error) -> Self {
        match source {
            crdt::Error::Stored(source) => Self::document_at_key(key, source),
            source => Self::Crdt(source),
        }
    }

    pub fn collection_schema_json(context: impl Into<String>, source: serde_json::Error) -> Self {
        Self::CollectionSchemaJson {
            context: context.into(),
            source,
        }
    }

    pub fn text_decode(context: impl Into<String>, source: std::string::FromUtf8Error) -> Self {
        Self::TextDecode {
            context: context.into(),
            source,
        }
    }

    pub fn lens_config_json(context: impl Into<String>, source: serde_json::Error) -> Self {
        Self::LensConfigJson {
            context: context.into(),
            source,
        }
    }
}

pub fn index_write_query_error(operation: &str, error: Error) -> query::error::QueryError {
    let error = match error {
        Error::QueryBoundary(source) => return source,
        // An index update fails for the reason its source gives, which is a
        // unique violation only when that is what it is.
        Error::UpdateIndex { source, .. } if !source.is_unique_constraint_violation() => {
            return index_write_query_error(operation, *source)
        }
        error => error,
    };
    let error = query_storage_context(error);
    if matches!(
        error,
        Error::NullForNonNillable { .. } | Error::MissingForNonNillable { .. }
    ) {
        query::error::QueryError::NotNullViolation(format!("{operation} error: {error}"))
    } else if matches!(
        error,
        Error::UniqueViolation { .. } | Error::UpdateIndex { .. }
    ) {
        query::error::QueryError::UniqueViolation(error.to_string())
    } else if error.is_unique_constraint_violation() {
        query::error::QueryError::UniqueViolation(
            storage::corekv::UNIQUE_CONSTRAINT_VIOLATION_MESSAGE.to_owned(),
        )
    } else {
        storage_query_error(error, &format!("{operation} error"))
    }
}

pub fn commit_query_error(error: Error) -> query::error::QueryError {
    let error = match error {
        Error::QueryBoundary(source) => return source,
        error => error,
    };
    let error = query_storage_context(error);
    let message = format!("commit error: {error}");
    if error.is_txn_retry_exhausted() {
        query::error::QueryError::transaction_retry_exhausted(message)
    } else if error.is_txn_conflict() {
        query::error::QueryError::transaction_conflict(message)
    } else {
        storage_query_error(error, "commit error")
    }
}

fn query_storage_context(error: Error) -> Error {
    match error {
        Error::SeArtifactStorage(source) => Error::Storage(source),
        error => error,
    }
}

pub(crate) fn storage_query_error(error: Error, context: &str) -> query::error::QueryError {
    map_storage_query_error(error, Some(context), |error| format!("{context}: {error}"))
}

/// An index read reports the engine's text, with the scan's context if any.
pub(crate) fn index_read_query_error(error: Error, context: Option<&str>) -> query::QueryError {
    map_storage_query_error(error, context, |error| {
        let detail = storage_detail(&error);
        match context {
            Some(context) => format!("{context}: {detail}"),
            None => detail.to_string(),
        }
    })
}

trait StorageErrorMessage: FnOnce(Error) -> String {}

impl<Message> StorageErrorMessage for Message where Message: FnOnce(Error) -> String {}

fn map_storage_query_error<Message>(
    error: Error,
    context: Option<&str>,
    message: Message,
) -> query::QueryError
where
    Message: StorageErrorMessage,
{
    match error {
        Error::QueryBoundary(source) => source,
        Error::Storage(storage::Error::VectorPendingLimit(message))
        | Error::SeArtifactStorage(storage::Error::VectorPendingLimit(message))
        | Error::Datastore(datastore::Error::Storage(storage::Error::VectorPendingLimit(
            message,
        ))) => query::error::QueryError::VectorPendingLimit(message),
        Error::Storage(storage::Error::ProjectionAcpInput(request))
        | Error::SeArtifactStorage(storage::Error::ProjectionAcpInput(request))
        | Error::Datastore(datastore::Error::Storage(storage::Error::ProjectionAcpInput(
            request,
        ))) => query::error::QueryError::NeedsInput(query::prepared::PreparedInputRequest::new(
            query::prepared::PreparedInputKind::ProjectionAcp,
            request.into_bytes(),
        )),
        Error::Storage(storage::Error::ProjectionPermissionDenied)
        | Error::SeArtifactStorage(storage::Error::ProjectionPermissionDenied)
        | Error::Datastore(datastore::Error::Storage(storage::Error::ProjectionPermissionDenied)) => {
            query::error::QueryError::permission_denied(
                storage::Error::ProjectionPermissionDenied.to_string(),
            )
        }
        Error::Storage(storage::Error::Io(cause))
        | Error::SeArtifactStorage(storage::Error::Io(cause))
        | Error::Datastore(datastore::Error::Storage(storage::Error::Io(cause))) => {
            let cause = match context {
                Some(context) => cause.with_context(context),
                None => cause,
            };
            query::error::QueryError::Storage(storage::Error::Io(cause))
        }
        Error::Storage(storage::Error::WalLatched(cause))
        | Error::SeArtifactStorage(storage::Error::WalLatched(cause))
        | Error::Datastore(datastore::Error::Storage(storage::Error::WalLatched(cause))) => {
            let cause = match context {
                Some(context) => cause.with_context(context),
                None => cause,
            };
            query::error::QueryError::Storage(storage::Error::WalLatched(cause))
        }
        Error::Storage(cause @ storage::Error::CommitIndeterminate(_))
        | Error::SeArtifactStorage(cause @ storage::Error::CommitIndeterminate(_))
        | Error::Datastore(datastore::Error::Storage(
            cause @ storage::Error::CommitIndeterminate(_),
        )) => query::error::QueryError::Storage(cause),
        other => query::error::QueryError::execution(message(other)),
    }
}

pub(crate) fn transaction_error(error: Error) -> query::error::QueryError {
    let error = match error {
        Error::QueryBoundary(source) | Error::Transaction(source) => return source,
        error => query_storage_context(error),
    };
    let cause = match error {
        Error::Storage(
            cause @ (storage::Error::Io(_)
            | storage::Error::WalLatched(_)
            | storage::Error::CommitIndeterminate(_)),
        )
        | Error::Datastore(datastore::Error::Storage(
            cause @ (storage::Error::Io(_)
            | storage::Error::WalLatched(_)
            | storage::Error::CommitIndeterminate(_)),
        )) => query::error::TransactionError::Storage(cause),
        other => query::error::TransactionError::execution(other.to_string()),
    };
    cause.into()
}

/// Result type for database operations.
pub type Result<T> = std::result::Result<T, Error>;

impl From<datastore::Error> for Error {
    fn from(error: datastore::Error) -> Self {
        match error {
            datastore::Error::Engine(source) => Self::Storage(source),
            datastore::Error::Exhausted(conflict) => {
                Self::Storage(storage::Error::TxnRetryExhausted(conflict))
            }
            other => Self::Datastore(other),
        }
    }
}

impl From<crate::DocAcpError> for Error {
    fn from(error: crate::DocAcpError) -> Self {
        Self::DocAcp(Box::new(error))
    }
}

impl From<crate::EncryptedIndexError> for Error {
    fn from(error: crate::EncryptedIndexError) -> Self {
        match error {
            crate::EncryptedIndexError::Db(source) => source,
            error => Self::EncryptedIndex(Box::new(error)),
        }
    }
}

/// Render an engine failure at a text port that already supplies its context.
pub(crate) fn storage_detail(error: &Error) -> &dyn std::fmt::Display {
    match error {
        Error::Storage(source) | Error::SeArtifactStorage(source) => source,
        other => other,
    }
}

pub(crate) fn retry_io_error(error: Error) -> storage::corekv::RetryAttemptError {
    match error {
        Error::Storage(source) | Error::SeArtifactStorage(source) => {
            storage::corekv::RetryAttemptError::Storage(source)
        }
        other => storage::corekv::RetryAttemptError::Abort(Box::new(other)),
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<crate::TruncateError> for Error {
    fn from(error: crate::TruncateError) -> Self {
        match error {
            crate::TruncateError::Db(error) => error,
            error => Self::Truncate(Box::new(error)),
        }
    }
}

impl From<crate::merge::MergeError> for Error {
    fn from(error: crate::merge::MergeError) -> Self {
        Self::Merge(Box::new(error))
    }
}

#[cfg(test)]
#[path = "../../tests/error/query_boundary.rs"]
mod query_boundary_tests;
