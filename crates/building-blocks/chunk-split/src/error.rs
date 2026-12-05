use crate::split::UnknownSplitterVersion;

/// A failure to construct a chunk splitter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    UnknownSplitterVersion(#[from] UnknownSplitterVersion),
}

pub type Result<Value> = std::result::Result<Value, Error>;
