//! Errors of the file tree.

/// What can go wrong in a file tree's names and paths.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A name is empty, `.`, `..`, or holds `/` or a zero byte.
    #[error("not a file name: {0}")]
    NotAName(String),
    /// A path does not begin with `/`, has an empty step, or a step is not a name.
    #[error("not a path: {0}")]
    NotAPath(String),
}

/// The result of a file tree operation.
pub type Result<T> = std::result::Result<T, Error>;
