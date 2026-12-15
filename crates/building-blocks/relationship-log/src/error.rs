/// Why a log or its context cannot be evaluated. Each one is a fault in the
/// input, not a verdict on an operation: a refused or void operation is a
/// normal result.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("operation {0} appears twice")]
    DuplicateOperation(String),

    #[error("operation {op} names parent {parent}, which the log does not hold")]
    MissingParent { op: String, parent: String },

    #[error("operation {0} is its own ancestor")]
    Cycle(String),

    #[error("creates of object {0} disagree on author, collection or links")]
    ConflictingCreates(String),

    #[error("revision {index} is not among the {count} revisions in force")]
    UnknownRevision { index: usize, count: usize },

    #[error("view head {0} is not in the log")]
    UnknownHead(String),

    #[error(
        "the validity of operation {0} depends on itself: the revisions in force are not a \
         management hierarchy"
    )]
    NotHierarchical(String),
}

pub type Result<T> = std::result::Result<T, Error>;
