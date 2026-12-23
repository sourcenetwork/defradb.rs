use crate::access::signed::SignedError;

/// Why an operation was refused before it was stored, or why the log could
/// not be read or judged.
#[derive(Debug, thiserror::Error)]
pub enum RelationshipError {
    /// The operation's blocks are not what an operation is.
    #[error("operation {cid} of policy {policy_id} is refused: {reason}")]
    Malformed {
        policy_id: String,
        cid: String,
        reason: String,
    },

    /// A block's signature does not verify, or the record does not decode.
    #[error("operation of policy {policy_id} is refused: {source}")]
    Signature {
        policy_id: String,
        #[source]
        source: SignedError,
    },

    /// The rules refuse a local operation, which is then not written.
    #[error(
        "the relationship log of policy {policy_id} refuses this operation by {author}: it is not authorized in what its author has seen"
    )]
    Refused { policy_id: String, author: String },

    /// The rules count a local operation as void as soon as it is written:
    /// an operation the log held when it was written withdraws what it
    /// relies on.
    #[error(
        "the relationship log of policy {policy_id} does not count this operation by {author}: something it relies on was withdrawn"
    )]
    Void { policy_id: String, author: String },

    /// A create the rules refuse.
    #[error(
        "not authorized to create document {doc_id} in its collection: the relationship log of policy {policy_id} refuses its create by {author}"
    )]
    CreateRefused {
        doc_id: String,
        policy_id: String,
        author: String,
    },

    /// A bump signed by anyone but the collection's owner.
    #[error(
        "only the owner of collection {collection} bumps it: the owner is {owner}, but this bump is made by {caller}"
    )]
    NotCollectionOwner {
        collection: String,
        owner: String,
        caller: String,
    },

    /// A bump to a revision that lost a fork.
    #[error("collection {collection} cannot move to revision {revision} of policy {policy_id}, which lost a fork")]
    BumpToVoid {
        collection: String,
        revision: String,
        policy_id: String,
    },

    /// A bump to a revision not further along than the one in force.
    #[error(
        "collection {collection} is on revision {in_force} of policy {policy_id}, and a bump moves a collection only to a later revision"
    )]
    BumpNotForward {
        collection: String,
        in_force: String,
        policy_id: String,
    },

    /// The node holds no genesis of the policy.
    #[error("policy {0} is not held")]
    PolicyNotHeld(String),

    /// A subject the log cannot record.
    #[error("subject {0} cannot be recorded in a relationship log")]
    UnsupportedSubject(String),

    /// No key signs the operation.
    #[error("an operation must be signed, but the node holds no key for {0} and has no identity of its own")]
    NoSigner(String),

    /// A request asked for an operation of its chain in a form this node
    /// cannot answer.
    #[error("a chained relationship operation cannot be signed: {0}")]
    Chain(String),

    /// The log or its context could not be evaluated.
    #[error("the relationship log of policy {policy_id} cannot be judged: {reason}")]
    Judge { policy_id: String, reason: String },

    /// Reading or writing the store failed.
    #[error(transparent)]
    Db(#[from] Box<crate::Error>),
}

impl From<crate::Error> for RelationshipError {
    fn from(error: crate::Error) -> Self {
        Self::Db(Box::new(error))
    }
}

/// A store failure, as the database reports it.
pub(super) fn store<E>(error: E) -> RelationshipError
where
    crate::Error: From<E>,
{
    RelationshipError::Db(Box::new(crate::Error::from(error)))
}

pub type Result<T> = std::result::Result<T, RelationshipError>;
