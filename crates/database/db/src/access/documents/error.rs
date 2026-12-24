use crate::access::authorship::NoAuthor;
use crate::access::relationships::RelationshipError;

/// Why a document block under a document policy is refused, or why its
/// document cannot be judged.
#[derive(Debug, thiserror::Error)]
pub enum DocumentError {
    /// The block is unsigned.
    #[error("block {cid} of document {doc_id} is refused: a block of a collection with a document policy must be signed")]
    Unsigned { doc_id: String, cid: String },

    /// The block names an author by an attestation this node did not make.
    #[error("block {cid} of document {doc_id} is refused: it names {attested} as its author, but only the node that signed it, {signer}, could attest that, and that is not this node")]
    ForeignAttestation {
        doc_id: String,
        cid: String,
        attested: String,
        signer: String,
    },

    /// The block's pin is not a list of operation CIDs.
    #[error("block {cid} of document {doc_id} is refused: its pin {pin} is not an operation CID")]
    BadPin {
        doc_id: String,
        cid: String,
        pin: String,
    },

    /// The rules refuse the block.
    #[error("block {cid} of document {doc_id} is refused: {reason}")]
    Refused {
        doc_id: String,
        cid: String,
        reason: String,
    },

    /// A local write the node would itself judge void.
    #[error("the write to document {doc_id} by {author} would not count: {reason}")]
    Void {
        doc_id: String,
        author: String,
        reason: String,
    },

    /// A stamp asked for by a caller who does not finalize the document in
    /// the log this node holds.
    #[error("the stamp of document {doc_id} by {author} is refused: its author does not finalize the document in the relationship log")]
    NotFinalizer { doc_id: String, author: String },

    /// A stamp asked for with no caller identity, when a grant to everyone
    /// does not give `finalize` on the document.
    #[error("the stamp of document {doc_id} by an anonymous caller is refused: a caller with no identity does not finalize the document in the relationship log")]
    AnonymousNotFinalizer { doc_id: String },

    #[error(transparent)]
    NoAuthor(#[from] NoAuthor),

    #[error(transparent)]
    Relationships(#[from] RelationshipError),

    #[error(transparent)]
    Db(#[from] Box<crate::Error>),
}

impl From<crate::Error> for DocumentError {
    fn from(error: crate::Error) -> Self {
        Self::Db(Box::new(error))
    }
}

impl From<datastore::Error> for DocumentError {
    fn from(error: datastore::Error) -> Self {
        Self::Db(Box::new(crate::Error::from(error)))
    }
}

pub(super) fn store<E>(error: E) -> DocumentError
where
    crate::Error: From<E>,
{
    DocumentError::Db(Box::new(crate::Error::from(error)))
}

pub type Result<T> = std::result::Result<T, DocumentError>;
