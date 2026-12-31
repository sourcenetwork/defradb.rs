//! The node crate's error type.
//!
//! One enum for the node, its trait surfaces and the benchmark
//! helpers. Each variant names one distinct failure and carries its source
//! (or the offending name), so a message reads the same wherever it is raised.

/// Failure of a node operation.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("retry_replicators trigger not installed")]
    RetryTriggerMissing,
    #[error("{0}")]
    ReplicatorPushOptions(#[source] db::Error),

    #[error(transparent)]
    Core(defra_core::Error),
    /// The fragment nesting limit does not fit a query thread's stack.
    #[error(transparent)]
    FragmentNesting(#[from] query::FragmentNestingError),
    /// The database rejected the operation.
    #[error(transparent)]
    Db(#[from] db::Error),
    /// A DID or identity key was rejected.
    #[error(transparent)]
    Identity(#[from] identity::Error),
    /// The caller's signing key may not sign for the caller.
    #[error(transparent)]
    CallerKey(#[from] crate::embedded_signer::EmbeddedSignerError),
    /// An HTTP request to an embedding service failed.
    #[cfg(not(target_arch = "wasm32"))]
    #[error(transparent)]
    Http(#[from] net::Error),
    /// A file or directory operation failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// A JSON document could not be read or written.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// The P2P transport failed.
    #[cfg(feature = "p2p")]
    #[error(transparent)]
    P2p(#[from] p2p::Error),
    /// The Pinc endpoint or protocol stream failed.
    #[cfg(feature = "p2p")]
    #[error(transparent)]
    Pinc(#[from] defra_pinc::Error),
    /// The HTTP server failed.
    #[cfg(feature = "http")]
    #[error(transparent)]
    HttpServer(#[from] defra_http::HttpError),
    /// A transaction operation failed.
    #[error(transparent)]
    Transaction(#[from] query::TransactionError),
    /// A transaction-scoped query operation failed.
    #[error(transparent)]
    Query(query::QueryError),
    /// The transaction does not exist, is finished, or belongs to another
    /// caller. Go's text for all three. A commit carries what is known of
    /// the transaction (`defra.txn.commit_outcome.no_open_txn`).
    #[error("transaction not found")]
    TransactionNotFound(Option<defra_core::CommitOutcome>),
    /// The commit lost a write conflict, which `.0` details. Go's text.
    #[error("transaction conflict. Please retry")]
    TransactionConflict(#[source] query::TransactionError),
    /// An HTTP server cannot expose transactions keyed only by embedder.
    #[error("HTTP requires identity-owned transactions; embedder-only ownership is local")]
    HttpEmbedderTransactionOwnership,
    /// A custom CRDT type could not be registered.
    #[error(transparent)]
    CustomCrdt(#[from] crdt::Error),

    /// A `@chunk` cutter could not be registered.
    #[error(transparent)]
    CustomCutter(#[from] chunk_split::Error),

    /// An access-control check or policy operation failed.
    #[error(transparent)]
    Acp(#[from] acp::Error),
    /// The node network runtime did not start.
    #[error(transparent)]
    EdgeRuntime(#[from] edge::EdgeError),
    /// A DAC policy operation was refused.
    #[error(transparent)]
    DacPolicy(#[from] db::DacPolicyError),
    /// A signed block could not be read or verified.
    #[error("{0}")]
    BlockAccess(#[source] db::Error),

    /// A lens or the lens listing is not the JSON Go writes; serde's message.
    #[error("{0}")]
    LensJson(#[source] serde_json::Error),
    /// A peer operation was refused.
    #[cfg(feature = "managed-p2p")]
    #[error(transparent)]
    Peer(#[from] defra_p2p_adapter::Error),
    /// A document write was refused.
    #[error(transparent)]
    Documents(#[from] query::documents::Error),
    /// An add-collection request was refused.
    #[error(transparent)]
    AddCollection(#[from] db::AddCollectionError),
    /// The identity acting on a request is malformed.
    #[error("malformed acting identity: {0}")]
    InvalidActingIdentity(#[source] identity::Error),
    /// A view operation was refused.
    #[error(transparent)]
    View(#[from] db::ViewError),
    /// An encrypted index operation was refused.
    #[error("{0}")]
    EncryptedIndex(#[source] db::Error),
    /// A backup export, a backup import or a store dump failed.
    #[error("{0}")]
    Backup(#[source] db::Error),

    /// An identity string is not a DID.
    #[error("invalid identity DID: {0}")]
    InvalidIdentityDid(#[source] identity::Error),
    /// The owner a document is given to is not a DID.
    #[error("invalid new owner DID: {0}")]
    InvalidNewOwner(#[source] identity::Error),
    /// Looking a collection up failed.
    #[error("failed to get collection '{collection}': {source}")]
    CollectionLookup {
        /// The collection that was looked up.
        collection: String,
        /// Why the lookup failed.
        source: Box<db::Error>,
    },
    /// The named collection does not exist.
    #[error("collection '{0}' does not exist")]
    CollectionMissing(String),
    /// A document relationship operation was refused.
    #[error(transparent)]
    DocAcp(db::DocAcpError),
    /// The on-chain provider could not be created.
    #[cfg(feature = "vera")]
    #[error("failed to create Vera provider: {0}")]
    VeraProvider(#[source] vera::ProviderError),

    /// The Vera node this node runs did not start or did not stop.
    #[cfg(feature = "embedded-vera")]
    #[error(transparent)]
    EmbeddedVera(#[from] vera_embedded::Error),

    /// Recovery can open only a device of an existing shared home.
    #[cfg(feature = "embedded-vera")]
    #[error("embedded Vera recovery requires an existing shared home")]
    EmbeddedVeraRecoveryRequiresHome,

    /// The configured keyring could not supply the validator's transport seed.
    #[cfg(feature = "embedded-vera")]
    #[error("failed to open the embedded Vera validator transport key: {0}")]
    EmbeddedVeraTransportKey(#[source] keyring::Error),
    /// The validator transport seed stored by the host is malformed.
    #[cfg(feature = "embedded-vera")]
    #[error("the embedded Vera validator transport seed must contain 32 bytes")]
    EmbeddedVeraTransportSeed,
    /// The host could not generate a validator transport seed.
    #[cfg(feature = "embedded-vera")]
    #[error("failed to generate an embedded Vera validator transport seed")]
    EmbeddedVeraTransportEntropy,

    /// A call did not run on the worker pool.
    #[error("{}", .0.caller_message())]
    WorkerPoolCall(#[source] workers::Error),
    /// The worker pool did not start.
    #[error("the worker pool did not start: {0}")]
    WorkerPoolStart(#[source] storage::Error),
    /// A peer for the node API could not be named.
    #[cfg(feature = "p2p")]
    #[error(transparent)]
    PeerName(#[from] defra_p2p_adapter::rpc::PeerNameError),
    /// A peer operation needs P2P and the node has none.
    #[error("P2P is not enabled for this node")]
    P2pDisabled,
    /// A peer ID did not parse.
    #[cfg(feature = "managed-p2p")]
    #[error("invalid peer ID: {0}")]
    InvalidPeerId(#[source] defra_p2p_adapter::P2PError),
    /// Authorizing a peer failed.
    #[cfg(feature = "managed-p2p")]
    #[error("failed to authorize peer: {0}")]
    PeerAuthorize(#[source] defra_p2p_adapter::P2PError),
    /// Revoking a peer failed.
    #[cfg(feature = "managed-p2p")]
    #[error("failed to revoke peer: {0}")]
    PeerRevoke(#[source] defra_p2p_adapter::P2PError),
    /// The pinc peer did not start.
    #[cfg(feature = "p2p")]
    #[error("pinc peer failed to start: {0}")]
    PincStart(#[source] defra_p2p_adapter::Error),
    /// An application topic operation was refused.
    #[cfg(feature = "p2p")]
    #[error(transparent)]
    P2pTopic(defra_p2p_adapter::P2PError),
    /// Application topics are available only through pinc.
    #[cfg(feature = "p2p")]
    #[error("application topics require the pinc transport")]
    P2pTopicTransport,
    /// The HTTP server was configured on a node with no network runtime.
    #[error("the HTTP server needs the network runtime")]
    HttpNeedsNetwork,
    /// P2P was configured on a node with no network runtime.
    #[error("P2P needs the network runtime")]
    P2pNeedsNetwork,
    /// The node identity DID is not in the signing registry.
    #[error("node identity DID {0} is not registered in the DefraDB signing registry")]
    NodeIdentityUnregistered(String),
    /// The registered node identity has no way to sign.
    #[error("node identity DID {0} is registered without local key bytes or a remote signer")]
    NodeIdentityUnusable(String),
    /// The registered node identity key did not load.
    #[error("failed to load registered node identity {did}: {source}")]
    NodeIdentityLoad {
        /// The registered DID.
        did: String,
        /// Why the key did not load.
        source: identity::Error,
    },
    /// The DID of a registered node identity could not be derived.
    #[error("failed to derive registered node identity DID: {0}")]
    NodeIdentityDerive(#[source] identity::Error),
    /// The key derives a different DID than the one registered.
    #[error("registered node identity DID mismatch: expected {expected}, derived {derived}")]
    NodeIdentityMismatch {
        /// The registered DID.
        expected: String,
        /// The DID the key derives.
        derived: String,
    },
    /// The registered key type is not supported.
    #[error("unsupported registered node identity key type {0}")]
    UnsupportedKeyType(String),
    /// The node identity DID given to the builder is invalid.
    #[error("invalid node identity DID: {0}")]
    InvalidNodeIdentityDid(#[source] identity::Error),
    /// [`crate::NodeBuilder::with_identity_only`] on a node with no identity
    /// to keep.
    #[error("an identity-only node needs a node identity")]
    IdentityOnlyNeedsIdentity,
    /// [`crate::NodeBuilder::with_identity_only`] on a node whose document
    /// access control is Vera.
    #[error(transparent)]
    SigningOffInVeraMode(#[from] defra_core::signing_mode::SigningOffInVeraMode),
    /// Node ACP needs a node identity.
    #[error("can not start nac without identity")]
    NodeAcpNeedsIdentity,
    /// A trusted document projector needs the node's actual DID.
    #[error("document projector requires a node identity DID")]
    DocumentProjectorNeedsIdentity,
    /// The node identity given for node ACP is invalid.
    #[error("invalid node identity DID for node ACP: {0}")]
    InvalidNodeAcpIdentity(#[source] identity::Error),
    /// Node ACP needs a locally held key.
    #[error(
        "node ACP requires the node identity to be backed by local key bytes so the node DID can own the policy"
    )]
    NodeAcpNeedsLocalKey,
    /// Enabling node ACP failed.
    #[error("failed to enable node ACP: {0}")]
    NodeAcpEnable(#[source] db::Error),
    /// The at-rest encryption keys were rejected.
    #[error("invalid at-rest encryption keys: {0}")]
    InvalidAtRestKeys(#[source] storage::Error),
    /// The regolith store did not open.
    #[error("failed to open regolith store: {0}")]
    StoreOpen(#[source] storage::Error),
    /// The in-memory regolith store did not open.
    #[error("failed to open in-memory regolith: {0}")]
    MemoryStoreOpen(#[source] storage::Error),
    /// A purge was asked of a node not in development mode, Go's text.
    #[error("operation not permitted whilst development mode is disabled. Operation: Purge")]
    PurgeNeedsDevelopment,
    /// A purge was asked of a node built without a purge handler.
    #[error("purge needs the embedding application to wipe the store and restart the node: register a purge handler (NodeBuilder::with_purge_handler)")]
    PurgeNeedsHandler,
    /// `shutdown_and_wipe` was called on a node another caller shut down.
    #[error("the node was already shut down by another caller; nothing was wiped")]
    WipeAfterShutdown,
    /// `shutdown_and_wipe` was called while another handle held the node.
    #[error("the node shut down but another handle to it still holds its store open; drop every other handle before shutdown_and_wipe; nothing was wiped")]
    WipeWhileHeld,
    /// The store or a directory the node owns could not be wiped.
    #[error("failed to wipe the store: {0}")]
    Wipe(#[source] storage::Error),
    /// The node's teardown failed; a caller that waited for another's
    /// shutdown sees the failure the first caller was given.
    #[error("{0}")]
    Shutdown(String),
    /// The database did not open.
    #[error("failed to open database: {0}")]
    DatabaseOpen(#[source] db::Error),
    /// The transaction cleanup interval is zero while idle cleanup is on.
    #[error("transaction cleanup interval must be non-zero when idle cleanup is enabled")]
    ZeroCleanupInterval,
    /// A response lacks a field of a record.
    #[error("missing {field} in {within}")]
    MissingIn {
        /// The missing field.
        field: &'static str,
        /// The record that lacks it.
        within: String,
    },
    /// A response lacks a field named at run time.
    #[error("missing {field} in {within}")]
    MissingField {
        /// The missing field.
        field: String,
        /// The record that lacks it.
        within: String,
    },
    /// A response lacks a list of records.
    #[error("missing {field} array for {owner}")]
    MissingArrayFor {
        /// The missing list.
        field: &'static str,
        /// The record that should own it.
        owner: String,
    },
    /// A response lacks the list of a collection.
    #[error("missing {collection} array in {within}")]
    MissingArray {
        /// The collection whose list is missing.
        collection: String,
        /// The response that lacks it.
        within: String,
    },
    /// A response lacks the document ID of a session.
    #[error("missing session _docID for {0}")]
    MissingSessionDocId(String),
    /// A response lacks the data of a query.
    #[error("missing response data for {0}")]
    MissingResponseData(String),
    /// A response lacks the document ID of a created record.
    #[error("missing {kind} for {owner} response={response}")]
    MissingCreatedDocId {
        /// What is missing, naming the record kind.
        kind: &'static str,
        /// What the record was created for.
        owner: String,
        /// The response received.
        response: String,
    },
    /// No session carries the given ID.
    #[error("no CodingSession found for session_id={0}")]
    SessionNotFound(String),
    /// A query came back with errors.
    #[error("{context}: {messages}")]
    QueryFailed {
        /// What the query was doing.
        context: String,
        /// The errors it returned.
        messages: String,
    },
    /// No retrieval task could be built from the fixture.
    #[error("failed to build any context-1-style coding retrieval tasks")]
    NoRetrievalTasks,
    /// A benchmark was asked for zero iterations.
    #[error("iterations must be greater than zero")]
    ZeroIterations,

    /// The node's store failed.
    #[error("{0}")]
    Storage(#[from] storage::corekv::Error),
    /// Access hooks were given to a node with no P2P transport.
    #[cfg(feature = "p2p")]
    #[error("access hooks require a P2P transport")]
    AccessHooksNeedP2P,
    /// Stream protocols were given to, or opened from, a node with no P2P
    /// transport.
    #[cfg(feature = "p2p")]
    #[error("stream protocols require a P2P transport")]
    StreamProtocolsNeedP2P,
    /// Local links were given to a node with no P2P transport to carry.
    #[cfg(feature = "p2p")]
    #[error("local links require a P2P transport")]
    LocalLinksNeedP2P,
    /// NAC could not be initialised.
    #[error("failed to initialize NAC: {0}")]
    NacInit(#[source] db::Error),
    /// The replicator retry ladder is not valid.
    #[error("invalid replicator retry intervals: {0}")]
    InvalidRetrySchedule(#[source] storage::Error),
    /// The limits on what a peer may use over P2P are not valid.
    #[cfg(feature = "p2p")]
    #[error("invalid P2P rpc limits: {0}")]
    InvalidRpcLimits(#[source] defra_p2p_adapter::rpc::RpcLimitsError),
    /// A node signing key did not load.
    #[error("failed to load {curve} key: {source}")]
    KeyLoad {
        /// The key's curve.
        curve: &'static str,
        /// Why it did not load.
        #[source]
        source: crypto::Error,
    },
    /// A node signing key could not be generated.
    #[error("failed to generate node signing key: {0}")]
    KeyGenerate(#[source] crypto::Error),
    /// A node identity could not be created from its key.
    #[error("failed to create node identity: {0}")]
    IdentityCreate(#[source] identity::Error),
    /// The DID of a node identity could not be derived.
    #[error("failed to derive node DID: {0}")]
    DidDerive(#[source] identity::Error),
    /// The node's DID is already held with another signer.
    #[error(transparent)]
    IdentityConflict(#[from] defra_core::signing::IdentityConflict),
    /// The caller's per-start peer key is not an Ed25519 private key.
    #[error("invalid p2p private key: {0}")]
    InvalidStartPeerKey(String),
    /// A genesis readers list is not a list of `Collection=field` pairs.
    #[error("genesis readers: {0}")]
    InvalidGenesisReaders(String),
    /// The store holds a plaintext peer key, which a keyring cannot take over.
    #[cfg(feature = "p2p")]
    #[error("plaintext peerstore /p2p/local-peer-key requires explicit keyring migration")]
    PlaintextPeerKey,
    /// A plaintext peer key file exists, which a keyring cannot take over.
    #[cfg(feature = "p2p")]
    #[error("plaintext peer key file '{}' requires explicit keyring migration", .0.display())]
    PlaintextPeerKeyFile(std::path::PathBuf),
    /// A plaintext legacy key exists, which a keyring cannot take over.
    #[cfg(feature = "p2p")]
    #[error("plaintext peerstore {0} requires explicit keyring migration")]
    PlaintextLegacyKey(&'static str),
    /// The keyring's peer key is not valid.
    #[cfg(feature = "p2p")]
    #[error("keyring peer key is corrupt: {0}")]
    KeyringKeyCorrupt(#[source] crypto::Error),
    /// The database names a keyring key that the keyring no longer holds.
    #[cfg(feature = "p2p")]
    #[error("peer key is missing from the configured keyring; restore the original keyring")]
    KeyringKeyMissing,
    /// A peer key could not be generated.
    #[cfg(feature = "p2p")]
    #[error("failed to generate peer key: {0}")]
    PeerKeyGenerate(#[source] crypto::Error),
    /// The keyring's ML-DSA-65 peer seed has the wrong length.
    #[cfg(feature = "p2p")]
    #[error("keyring ML-DSA-65 peer seed is corrupt: {0}")]
    KeyringMlDsaSeedCorrupt(#[source] MlDsaSeedLength),
    /// The keyring did not take the peer key.
    #[cfg(feature = "p2p")]
    #[error("failed to persist peer key in keyring: {0}")]
    KeyringPersist(#[source] keyring::Error),
    /// The keyring could not be read.
    #[cfg(feature = "p2p")]
    #[error("failed to read peer key from keyring: {0}")]
    KeyringRead(#[source] keyring::Error),
    /// The keyring's peer identity is not the one this database recorded.
    #[cfg(feature = "p2p")]
    #[error("keyring peer identity does not match this database")]
    KeyringIdentityMismatch,
    /// The database was started with a keyring and needs it again.
    #[cfg(feature = "p2p")]
    #[error("this database requires its application-owned peer keyring")]
    PeerKeyringRequired,
    /// The stored peer key could not be read.
    #[cfg(feature = "p2p")]
    #[error("failed to read peer key: {0}")]
    PeerKeyRead(#[source] storage::corekv::Error),
    /// The peer key could not be stored.
    #[cfg(feature = "p2p")]
    #[error("failed to store peer key: {0}")]
    PeerKeyStore(#[source] storage::corekv::Error),
    /// The stored peer key has the wrong length.
    #[cfg(feature = "p2p")]
    #[error("stored peer key is corrupt: {0}")]
    StoredPeerKeyCorrupt(#[source] SeedLength),
    /// The stored ML-DSA-65 peer seed has the wrong length.
    #[cfg(feature = "p2p")]
    #[error("stored ML-DSA-65 peer seed is corrupt: {0}")]
    StoredMlDsaSeedCorrupt(#[source] MlDsaSeedLength),
    /// A peer key file has the wrong length.
    #[cfg(feature = "p2p")]
    #[error("peer key file '{}' is corrupt: {source}", path.display())]
    PeerKeyFileCorrupt {
        /// The file.
        path: std::path::PathBuf,
        /// Why it is corrupt.
        #[source]
        source: SeedLength,
    },
    /// A peer key file could not be read.
    #[cfg(feature = "p2p")]
    #[error("failed to read peer key file '{}': {source}", path.display())]
    PeerKeyFileRead {
        /// The file.
        path: std::path::PathBuf,
        /// Why it could not be read.
        #[source]
        source: std::io::Error,
    },
    /// A peer key seed has the wrong length.
    #[cfg(feature = "p2p")]
    #[error(transparent)]
    SeedLength(#[from] SeedLength),
    /// A transaction could not be created.
    #[error("failed to create transaction: {0}")]
    TxnCreate(#[source] db::Error),
    /// A collection lookup failed.
    #[error("get collection error: {0}")]
    CollectionLookupFailed(#[source] db::Error),
}

/// A peer key seed was not 32 bytes.
#[cfg(feature = "p2p")]
#[derive(Debug, thiserror::Error)]
#[error("expected a 32-byte Ed25519 seed, got {0} bytes")]
pub struct SeedLength(pub usize);

/// An ML-DSA-65 peer seed was not 32 bytes.
#[cfg(feature = "p2p")]
#[derive(Debug, thiserror::Error)]
#[error("expected a 32-byte ML-DSA-65 seed, got {0} bytes")]
pub struct MlDsaSeedLength(pub usize);

impl From<defra_core::Error> for Error {
    fn from(error: defra_core::Error) -> Self {
        match error {
            defra_core::Error::IdentityConflict(error) => Self::IdentityConflict(error),
            error => Self::Core(error),
        }
    }
}

impl Error {
    pub(crate) fn worker_pool_call(source: workers::Error) -> Self {
        source.report("node call");
        Self::WorkerPoolCall(source)
    }

    /// What a failed commit or write lets its caller conclude
    /// (`defra.txn.commit_outcome`); `None` when the error says nothing about
    /// a commit.
    pub fn commit_outcome(&self) -> Option<defra_core::CommitOutcome> {
        match self {
            Self::Transaction(error) => error.commit_outcome(),
            Self::Query(error) => error.commit_outcome(),
            Self::TransactionNotFound(outcome) => *outcome,
            Self::TransactionConflict(error) => error.commit_outcome(),
            _ => None,
        }
    }

    /// A response lacks `field` in the record rendered by `within`.
    pub fn missing(field: &'static str, within: impl std::fmt::Display) -> Self {
        Self::MissingIn {
            field,
            within: within.to_string(),
        }
    }

    /// Whether running the same work again may succeed: a lost write
    /// conflict, or a transaction failure the engine marks retryable.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::TransactionConflict(_) => true,
            Self::Transaction(error) => error.is_retryable(),
            _ => false,
        }
    }

    /// This failure as a query response's error, keeping its [`Self::code`].
    pub(crate) fn into_response(self) -> query::QueryResponse {
        let error = query::QueryResponseError::new(self.to_string());
        query::QueryResponse::error(match self.code() {
            Some(code) => error.with_code(code),
            None => error,
        })
    }

    /// The stable code a client classifies this failure by, when it has one:
    /// an added collection's refusal, or a document refusal as the HTTP API
    /// reports it (`extensions.code`, the REST body's `code`).
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::AddCollection(refused) => refused.code(),
            Self::Documents(error) => error.code(),
            Self::Query(error) => error.code(),
            _ => None,
        }
    }
}

/// Result alias for node operations.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<db::DocAcpError> for Error {
    /// A refusal the node has its own variant for keeps it, so a caller
    /// matching on the ACP's or the transaction's error still finds it.
    fn from(error: db::DocAcpError) -> Self {
        match error {
            db::DocAcpError::Db(error) => Self::Db(error),
            db::DocAcpError::DacPolicy(error) => Self::DacPolicy(error),
            db::DocAcpError::Acp(error) => Self::Acp(error),
            db::DocAcpError::Query(error) => error.into(),
            db::DocAcpError::Transaction(error) => Self::Transaction(error),
            db::DocAcpError::InvalidIdentityDid(error) => Self::InvalidIdentityDid(error),
            db::DocAcpError::CollectionMissing(name) => Self::CollectionMissing(name),
            error => Self::DocAcp(error),
        }
    }
}

impl From<query::QueryError> for Error {
    fn from(source: query::QueryError) -> Self {
        match source {
            query::QueryError::Transaction(source) => Self::Transaction(source),
            query::QueryError::Documents(source) => Self::Documents(source),
            query::QueryError::FragmentNesting(source) => Self::FragmentNesting(source),
            source => Self::Query(source),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use tracing_subscriber::Layer;

    struct CountEvents(Arc<AtomicUsize>);

    impl<S> Layer<S> for CountEvents
    where
        S: tracing::Subscriber,
    {
        fn on_event(&self, _: &tracing::Event<'_>, _: Context<'_, S>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_worker_pool_call_reports_the_caller_sentence_and_keeps_its_source() {
        let events = Arc::new(AtomicUsize::new(0));
        let subscriber = tracing_subscriber::registry().with(CountEvents(events.clone()));
        let _guard = tracing::subscriber::set_default(subscriber);
        let source = workers::Error::Panicked {
            task: "node call",
            message: "secret".into(),
        };
        let error = Error::worker_pool_call(source.clone());
        assert_eq!(events.load(Ordering::Relaxed), 1);

        assert_eq!(
            error.to_string(),
            "the request failed on an internal error; see the node's log"
        );
        assert!(!error.to_string().contains("secret"));
        assert_eq!(events.load(Ordering::Relaxed), 1);
        assert!(
            std::error::Error::source(&error)
                .and_then(|source| source.downcast_ref::<workers::Error>())
                .is_some_and(|linked| *linked == source),
            "the worker error stays linked as the source"
        );
    }

    #[test]
    fn a_shutdown_worker_call_reports_once_and_keeps_its_message() {
        let events = Arc::new(AtomicUsize::new(0));
        let subscriber = tracing_subscriber::registry().with(CountEvents(events.clone()));
        let _guard = tracing::subscriber::set_default(subscriber);
        let error = Error::worker_pool_call(workers::Error::ShutDown);
        assert_eq!(error.to_string(), "the node is shutting down; try again");
        assert_eq!(error.to_string(), "the node is shutting down; try again");
        assert_eq!(events.load(Ordering::Relaxed), 1);
    }
}
