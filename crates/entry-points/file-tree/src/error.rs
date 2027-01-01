//! Errors of the file tree.

/// What can go wrong in a file tree.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A name is empty, `.`, `..`, or holds `/` or a zero byte.
    #[error("not a file name: {0}")]
    NotAName(String),
    /// A path does not begin with `/` or has an empty step.
    #[error("not a path: {0}")]
    NotAPath(String),
    /// The collection lacks one of the five fields, or has it with another kind.
    #[error("not a file tree. Collection: {collection}, Field: {field}")]
    NotATree { collection: String, field: String },
    /// No entry at the path asked for.
    #[error("no such file or folder: {0}")]
    NoEntry(String),
    /// The path leads through an entry that is not a folder.
    #[error("not a folder: {0}")]
    NotAFolder(String),
    /// The path leads to an entry that is not a file.
    #[error("not a file: {0}")]
    NotAFile(String),
    /// An entry of that name is already in the folder.
    #[error("already exists: {0}")]
    Exists(String),
    /// A folder can not go into itself or below itself.
    #[error("a folder can not be moved into itself: {0}")]
    IntoItself(String),
    /// A folder is removed with what is in it only when asked.
    #[error("folder is not empty: {0}")]
    NotEmpty(String),
    /// The top is no entry, so nothing moves or removes it.
    #[error("the top of the tree stays: {0}")]
    TheTop(String),
    /// The node answered with an error.
    #[error("{0}")]
    Node(String),
    /// The node itself refused.
    #[error(transparent)]
    Embedded(#[from] defra_node::Error),
    /// The bytes of a file were refused.
    #[error(transparent)]
    Bytes(#[from] db::Error),
}

/// The result of a file tree operation.
pub type Result<T> = std::result::Result<T, Error>;
