use crate::split::{UnknownCutter, UnknownSplitterVersion};

/// A failure to construct a chunk cutter.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    UnknownSplitterVersion(#[from] UnknownSplitterVersion),
    #[error(transparent)]
    UnknownCutter(#[from] UnknownCutter),
}

pub type Result<Value> = std::result::Result<Value, Error>;
