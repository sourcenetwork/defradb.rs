//! CLI error types

use std::path::PathBuf;

use thiserror::Error;

/// CLI result type
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// The commit outcome the server answered with, or that the client
    /// concluded for a write it got no answer to (`defra.txn.commit_outcome`).
    pub fn commit_outcome(&self) -> Option<defra_core::CommitOutcome> {
        match self {
            Self::Reply { outcome, .. } => *outcome,
            Self::Unanswered(_) => Some(defra_core::CommitOutcome::Indeterminate),
            _ => None,
        }
    }

    /// This server answer to a write, `indeterminate` unless the server said
    /// what the commit did: the write may have committed before the server
    /// failed (`defra.txn.commit_outcome.indeterminate`).
    pub fn unless_outcome_known(self) -> Self {
        let indeterminate = Some(defra_core::CommitOutcome::Indeterminate);
        match self {
            Self::Server(message) => Self::Reply {
                message,
                code: None,
                outcome: indeterminate,
            },
            Self::Reply {
                message,
                code,
                outcome: None,
            } => Self::Reply {
                message,
                code,
                outcome: indeterminate,
            },
            other => other,
        }
    }

    /// This server answer to a request that commits nothing, with any
    /// commit outcome its body carried dropped: there is no commit for it to
    /// describe (`defra.txn.commit_outcome.indeterminate`).
    pub fn without_outcome(self) -> Self {
        match self {
            Self::Reply {
                message,
                code: None,
                ..
            } => Self::Server(message),
            Self::Reply { message, code, .. } => Self::Reply {
                message,
                code,
                outcome: None,
            },
            other => other,
        }
    }
}

/// CLI errors
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("failed to determine home directory")]
    HomeDirectory,

    #[error("failed to create directory {path}: {source}")]
    CreateDirectory {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("failed to read config file {path}: {source}")]
    ReadConfig {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("failed to parse config file {path}: {source}")]
    ParseConfig {
        path: PathBuf,
        source: crate::config::ConfigYamlError,
    },

    #[error("failed to read secret file {path}: {source}")]
    ReadSecretFile {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("invalid secret file {path} at line {line}")]
    ParseSecretFile { path: PathBuf, line: usize },

    #[error("failed to write config file {path}: {source}")]
    WriteConfig {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("failed to serialize config: {0}")]
    SerializeConfig(#[from] crate::config::ConfigSerializeError),

    #[error("invalid log level: {0}")]
    InvalidLogLevel(String),

    #[error("invalid log format: {0}")]
    InvalidLogFormat(String),

    #[error("invalid log output: {0}")]
    InvalidLogOutput(String),

    #[error("invalid keyring backend: {0}")]
    InvalidKeyringBackend(String),

    #[error("invalid datastore type: {0}")]
    InvalidDatastore(String),

    #[error("invalid config: {0}")]
    InvalidConfig(String),

    #[error("invalid config: {0}")]
    InvalidRetrySchedule(#[source] storage::Error),

    #[error("invalid ACP type: {0}")]
    InvalidAcpType(String),

    #[error(transparent)]
    SigningOffInVeraMode(#[from] defra_core::signing_mode::SigningOffInVeraMode),

    #[error("storage error: {0}")]
    Storage(#[from] storage::Error),

    /// `--tx` named for a store backup, which belongs to the node, not to a
    /// transaction; the same refusal the node's HTTP API gives.
    #[error("store backups do not run in a transaction")]
    StoreBackupInTransaction,

    #[error("P2P error: {0}")]
    P2P(#[from] p2p::Error),

    #[error("P2P error: {0}")]
    Pinc(#[from] defra_pinc::Error),

    #[error("P2P error: {0}")]
    P2PAdapter(#[from] defra_p2p_adapter::Error),

    #[error("crypto error: {0}")]
    Crypto(#[from] crypto::Error),

    #[error("{0}")]
    CompiledQueries(#[from] db::Error),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("logging initialization failed: {0}")]
    LoggingInit(String),

    #[error("signal handling error: {0}")]
    Signal(String),

    #[error("failed to serve the hub diagnostics on {address}: {source}")]
    HubDiagnosticsBind {
        address: std::net::SocketAddr,
        #[source]
        source: std::io::Error,
    },

    #[error("purge stopped the node without wiping it: {0}")]
    PurgeTeardown(String),

    #[error("the node did not shut down cleanly: {0}")]
    Shutdown(String),

    #[error("JSON serialization error: {0}")]
    JsonSerialization(#[from] serde_json::Error),

    #[error(transparent)]
    Schema(schema::SchemaError),

    #[error("invalid API address '{0}': {1}")]
    InvalidApiAddress(String, String),

    #[error(
        "incomplete TLS configuration: both pubkey_path and privkey_path must be set, or neither"
    )]
    IncompleteTlsConfig,
    #[error(
        "incomplete TLS configuration: both --ws-tls-cert and --ws-tls-key must be set, or neither"
    )]
    IncompleteHubTls,

    #[error("keyring error: {0}")]
    Keyring(String),

    #[error(
        "the keyring already holds the {0}, and it was not chosen to be replaced; nothing was overwritten"
    )]
    KeyExists(&'static str),

    #[error("identity error: {0}")]
    Identity(#[from] identity::Error),

    #[error("invalid identity: {0}")]
    InvalidIdentity(String),

    #[error("HTTP request failed: {0}")]
    HttpRequest(#[from] net::Error),

    /// A write that was sent and got no answer (a timeout, a connection
    /// closed mid-reply): it may have committed. The same text as
    /// [`Error::HttpRequest`].
    #[error("HTTP request failed: {0}")]
    Unanswered(#[source] net::Error),

    #[error("server returned error: {0}")]
    Server(String),

    #[error("server returned error: {0}")]
    DatabaseServer(#[source] db::Error),

    /// The server's refusal with the stable code its body carries, and the
    /// commit outcome when it says what the commit did. Printed as
    /// [`Self::Server`] is, so the CLI shows Go's text alone.
    #[error("server returned error: {message}")]
    Reply {
        message: String,
        code: Option<String>,
        outcome: Option<defra_core::CommitOutcome>,
    },

    #[error(transparent)]
    Documents(#[from] query::documents::Error),

    #[error(transparent)]
    Query(query::QueryError),

    #[error(
        "server returned error: output file {path} already exists (use --overwrite to replace)"
    )]
    SdlOutputExists {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("server returned error: failed to write output file {path}: {source}")]
    WriteSdl {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("failed to read file {path}: {source}")]
    ReadFile {
        path: PathBuf,
        source: std::io::Error,
    },

    /// Go's `ErrCreateFile`.
    #[error("failed to create file: {source}. Filepath: {path}")]
    CreateFile {
        path: PathBuf,
        source: std::io::Error,
    },

    /// Go's `ErrOpenFile`.
    #[error("failed to open file: {source}. Filepath: {path}")]
    OpenFile {
        path: PathBuf,
        source: std::io::Error,
    },

    /// A backup file that does not check out, as `defra.backup.car.verify`
    /// and `defra.backup.car.verify.chain` name it.
    #[error("{0}")]
    CheckFailed(String),

    /// A backup file that does not check out, carrying the database error that
    /// says why, as `defra.backup.car.verify` and `defra.backup.car.compact`
    /// name it.
    #[error("{0}")]
    CheckFailedDb(#[source] db::Error),

    /// A chain whose files do not form one, named by the files' paths,
    /// carrying the structured chain error (`defra.backup.car.verify.chain`).
    #[error("{message}")]
    ChainBroken {
        message: String,
        #[source]
        error: db::backup::ChainError,
    },

    #[error("collection not found: {0}")]
    CollectionNotFound(String),

    #[error("missing required input: {0}")]
    MissingInput(String),

    /// A flag's value did not parse. Go's `NewErrParsingArgument`.
    #[error("failed to parse {name}: {reason}")]
    ParsingArgument { name: &'static str, reason: String },

    #[error("invalid identifier: {0}")]
    InvalidIdentifier(String),

    #[error("{reason}. Field: {field}")]
    InvalidIndexField { field: String, reason: &'static str },

    #[error("invalid vector index config: {0}")]
    InvalidVectorIndexConfig(String),

    #[error("operation not permitted whilst development mode is disabled")]
    OperationRequiresDeveloperMode,

    /// `defra.backup.car.import.local_file`: a backup imported into the store
    /// on this machine, with no node running, refuses what only a node can
    /// decide or allow.
    #[error("a local import needs a store on disk, and this node keeps its store in memory")]
    LocalImportNeedsDisk,

    #[error(
        "a local import needs the node's document ACP to be local or none: this node's document ACP is {0}"
    )]
    LocalImportRemoteAcp(crate::config::AcpDocumentType),

    #[error("the store at {0} is in use: stop the node on it before importing a backup into it")]
    LocalImportStoreInUse(PathBuf),

    #[error(
        "a local import into a store whose node access control is enabled needs an identity to write as: name one with --identity, or let `defradb start` give the store a node identity"
    )]
    LocalImportNeedsIdentity,

    #[error("{0}")]
    LocalImport(#[source] db::Error),

    #[error("failed to initialize HTTP client: {0}")]
    HttpClientInit(String),

    /// A backup import whose upload went `seconds` without the server taking
    /// the next piece of the file, or answering once it had them all.
    #[error("the backup import stalled: the server took nothing for {seconds} s")]
    ImportStalled { seconds: u64 },

    #[error("invalid URL '{0}': {1}")]
    InvalidUrl(String, String),

    /// Names where the key is not hex, never the character found there: the
    /// message is shown on screen, and the key is a secret.
    #[error("invalid hex key: {0}")]
    InvalidHexKey(String),

    #[error("invalid AES-256 key length: {0} bytes, expected 32")]
    InvalidAes256KeyLength(usize),

    #[error("invalid Ed25519 key length: {0} bytes, expected 64")]
    InvalidEd25519KeyLength(usize),

    #[error("invalid peer key: {0}")]
    InvalidPeerKey(String),

    #[error("failed to resolve binary: {0}")]
    ResolveBinary(std::io::Error),

    #[error("failed to start defradb: {0}")]
    StartDefraDb(String),

    #[error("setup did not complete: {0}")]
    SetupIncomplete(String),
}

impl Error {
    /// The stable code the server or the documents API reported with this
    /// refusal, when it reported one.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Reply { code, .. } => code.as_deref(),
            Self::Documents(error) => error.code(),
            _ => None,
        }
    }
}

impl From<schema::SchemaError> for Error {
    fn from(error: schema::SchemaError) -> Self {
        match error {
            schema::SchemaError::JsonValue(cause) => Self::JsonSerialization(cause),
            cause => Self::Schema(cause),
        }
    }
}

impl From<query::QueryError> for Error {
    fn from(error: query::QueryError) -> Self {
        match error {
            query::QueryError::Documents(source) => Self::Documents(source),
            source => Self::Query(source),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn a_typed_unique_refusal_keeps_its_code() {
        let refused = Error::Documents(query::documents::Error::UniqueViolation(
            "can not index a doc's field(s) that violates unique index".into(),
        ));

        assert_eq!(
            refused.code(),
            Some(query::executor::UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE)
        );
    }
}
