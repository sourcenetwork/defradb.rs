use cid::Cid;

/// Why a backup export, a backup import, a backup check or a store dump
/// failed. HTTP, the CLI, FFI and the embedded node all report these texts
/// unchanged.
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    /// The import input could not be read as JSON.
    #[error("failed to parse JSON: {0}")]
    ImportJson(#[source] serde_json::Error),
    /// The import could not read its file or save a document.
    #[error("{0}")]
    Import(String),
    /// The store could not be read.
    #[error("{action}: {source}")]
    Dump {
        action: &'static str,
        source: storage::Error,
    },
    /// An export named a collection the node does not have.
    #[error("failed to get collection: collection not found. Name: {0}")]
    CollectionNotFound(String),
    /// Documents whose history the node no longer holds whole, by DocID in
    /// ID order.
    #[error("cannot back up documents whose history was pruned: {}", .0.join(", "))]
    PrunedHistory(Vec<String>),
    /// Documents whose blocks are all on the node but which name an
    /// encryption block it does not hold, by DocID in ID order.
    #[error("cannot back up documents whose encryption keys are missing: {}", .0.join(", "))]
    MissingKeys(Vec<String>),
    /// The export reached encryption keys and was not asked to include them.
    #[error(
        "the backup would hold plaintext encryption keys: export with --include-keys to allow it"
    )]
    PlaintextKeys,
    /// A block a collection definition, a lens or a collection's history
    /// links is not on the node.
    #[error("the node does not hold block {0}, which the backup needs")]
    MissingBlock(Cid),
    /// A stored block does not decode as the block its link says it is.
    #[error("block {0} does not decode")]
    UndecodableBlock(Cid),
    /// A stored value the export reads does not decode.
    #[error("{0}")]
    Corrupt(String),
    /// The export task stopped before the archive's end.
    #[error("the backup export stopped before it finished")]
    Stopped,
    /// The archive could not be written or read.
    #[cfg(not(target_arch = "wasm32"))]
    #[error(transparent)]
    Archive(#[from] car::Error),
    /// A backup block links a block no file before it holds: the block, then
    /// the CID it names. Boxed, as two CIDs would double every error's size.
    #[error("backup block {} names {}, which is not in the backup", .0.0, .0.1)]
    UnknownLink(Box<(Cid, Cid)>),
    /// A block's signature does not verify.
    #[error("backup block {0} has an invalid signature")]
    InvalidSignature(Cid),
}
