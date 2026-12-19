use cid::Cid;

/// Why a backup export, a backup import, a backup check or a store dump
/// failed. HTTP, the CLI, FFI and the embedded node all report these texts
/// unchanged.
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    /// The store could not be read.
    #[error("{action}: {source}")]
    Dump {
        action: &'static str,
        source: storage::Error,
    },
    /// A store backup was refused or failed (`defra.backup.store`).
    #[cfg(not(target_arch = "wasm32"))]
    #[error(transparent)]
    Store(std::sync::Arc<storage::corekv::StoreBackupFailure>),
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
    /// A block whose links break the order the export writes in, or one that
    /// no longer decodes, where the export's first read of the same history
    /// found it in order: the two reads disagree.
    #[error("backup cannot re-read block {0} in the order its first read found it: the export's two reads of that history disagree")]
    BrokenOrder(Cid),
    /// A stored value the export reads, or a value of the backup the import
    /// restores, does not decode.
    #[error("{0}")]
    Corrupt(String),
    /// The export task stopped before the archive's end.
    #[error("the backup export stopped before it finished")]
    Stopped,
    /// The archive could not be written or read.
    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    #[error(transparent)]
    Archive(#[from] car::Error),
    /// A backup block links a block no file before it holds: the block, then
    /// the CID it names. Boxed, as two CIDs would double every error's size.
    #[error("backup block {} names {}, which is not in the backup", .0.0, .0.1)]
    UnknownLink(Box<(Cid, Cid)>),
    /// A block's signature does not verify.
    #[error("backup block {0} has an invalid signature")]
    InvalidSignature(Cid),
    /// The import's caller stopped sending the file before its end.
    #[error("the backup import stopped before the file ended")]
    ImportStopped,
    /// The backup holds a collection whose name the node gives another
    /// collection.
    #[error("collection {0} exists with a different collection ID")]
    CollectionClash(String),
    /// The backup holds a policy whose ID the node gives another body.
    #[error("policy {0} exists with a different body")]
    PolicyClash(String),
    /// An index the backup gives a collection that the node could not
    /// build over the documents it holds: the index, its collection, then
    /// why. Boxed, as the three would make every result this large.
    #[error("backup index {} on collection {} could not be built: {}", .0.0, .0.1, .0.2)]
    IndexNotBuilt(Box<(String, String, String)>),
    /// An incremental backup names a parent, by its trailer CID, that the
    /// node has no record of importing.
    #[error("incremental backup needs its parent {0} imported first")]
    MissingParent(Cid),
    /// An incremental backup whose parent chain the node holds: restoring one
    /// is #4116's.
    #[error("an incremental backup cannot be imported yet")]
    IncrementalImport,
    /// A backup holding document ACP policies (and the relationships granted
    /// under them), imported into a node whose document ACP is remote: the
    /// chain, not the node, holds those, so the import cannot restore them.
    #[error("backup holds document access control policies and relationships, which a node on remote document ACP cannot restore: import it into a node with local document ACP, or export it again without the collections that have a policy")]
    RemoteAcp,
    /// A document or collection head the backup names is not in it.
    #[error("backup head {0} is not in the backup")]
    MissingHead(Cid),
    /// Two document records name the same head the backup has not held yet:
    /// the head's owner would be ambiguous.
    #[error("backup names head {0} in more than one document record")]
    RepeatedHead(Cid),
    /// A block whose encrypted field the backup gave no key for before it
    /// (`defra.backup.car.import.missing_key`).
    #[error("backup is missing the encryption key for document {0}")]
    MissingKey(String),
    /// A block the merge did not apply: the block, then why. Boxed, as a CID
    /// and a reason would double every error's size.
    #[error("backup block {} was not merged: {}", .0.0, .0.1)]
    NotMerged(Box<(Cid, String)>),
    /// The definitions, policies and records before the backup's first
    /// document pass what an import holds: a real prelude is far smaller.
    #[error("backup prelude is larger than an import holds: over {bytes} bytes of definitions and policies or {records} records")]
    PreludeTooLarge { bytes: usize, records: usize },
    /// More signatures arrived whose blocks have not than an export ever
    /// leaves waiting.
    #[error("backup holds more than {0} signatures whose blocks have not come")]
    UnmatchedSignatures(usize),
    /// More heads were named and not yet held than an import holds.
    #[error("backup names more than {0} heads it has not held yet")]
    TooManyAwaited(usize),
    /// A version, policy or lens record after the records that follow it in
    /// a backup (`defra.backup.car.format.order`).
    #[error("backup {0} record is out of order: it comes after the definitions ended")]
    OutOfOrder(&'static str),
    /// The backup was imported before, with another trailer: the recorded
    /// trailer CID, then this file's. Boxed, as two CIDs would double every
    /// error's size.
    #[error("backup was imported before with trailer CID {}, and this file's trailer CID is {}", .0.0, .0.1)]
    TrailerMismatch(Box<(Cid, Cid)>),
    /// A relationship on a document this import did not create.
    #[error("backup relationship names document {0}, which this import did not create")]
    ForeignRelationship(String),
    /// A relationship on a collection this import did not create.
    #[error("backup relationship names collection {0}, which this import did not create")]
    ForeignCollectionRelationship(String),
    /// A policy for a collection version the node serves without one.
    #[error("backup gives collection version {0} a policy, but this node serves it without one")]
    PolicyOnPublicVersion(String),
    /// A `@branchable` collection version the node serves as a plain one.
    #[error("backup gives collection version {0} @branchable, but this node serves it as a plain collection")]
    BranchableOnPlainVersion(String),
    /// A collection version record naming a collection other than the one
    /// the node stores the version under: the version, the record's
    /// collection, then the stored version's.
    #[error("backup gives collection version {} as collection {}, but the node holds it as collection {}", .0.0, .0.1, .0.2)]
    CollectionVersionMismatch(Box<(String, String, String)>),
    /// A document record whose head belongs to another document, by head,
    /// the record's document and the head's.
    #[error("backup head {} belongs to document {}, not to document {} its record names", .0.0, .0.2, .0.1)]
    ForeignHead(Box<(Cid, String, String)>),
    /// A collection record for a collection the backup's version records do
    /// not hold as `@branchable`: only those have a record
    /// (`defra.backup.car.format`).
    #[error("backup collection record for {0} names a collection its version records do not hold as @branchable")]
    ForeignCollectionRecord(Cid),
    /// A collection record naming a document's head, by collection, head
    /// and document.
    #[error("backup collection record for {} names head {}, which belongs to document {}", .0.0, .0.1, .0.2)]
    DocumentHeadInCollection(Box<(String, Cid, String)>),
    /// The block store failed under the import.
    #[error(transparent)]
    Blockstore(#[from] blockstore::Error),
}

impl BackupError {
    /// Whether the store under the backup ran out of space: an import that
    /// fills the disk is reported as such, not as an internal failure.
    pub(crate) fn is_storage_full(&self) -> bool {
        match self {
            Self::Dump { source, .. } | Self::Blockstore(blockstore::Error::Storage(source)) => {
                source.is_storage_full()
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::Store(failure) => failure.cause().is_storage_full(),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> storage::Error {
        storage::Error::from(std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            "fixture full",
        ))
    }

    #[test]
    fn a_full_store_under_an_import_is_reported_as_full() {
        let error =
            crate::Error::Backup(BackupError::Blockstore(blockstore::Error::Storage(full())));
        assert!(error.is_storage_full());
        let error = crate::Error::Backup(BackupError::Dump {
            action: "read",
            source: full(),
        });
        assert!(error.is_storage_full());
        let error = crate::Error::Backup(BackupError::Blockstore(blockstore::Error::Storage(
            storage::Error::NotFound,
        )));
        assert!(!error.is_storage_full());
    }
}
