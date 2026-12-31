use crate::split::{CutterHash, RegistryError, UnknownCutter, UnknownSplitterVersion};

/// A failure to construct a chunk cutter.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    UnknownSplitterVersion(#[from] UnknownSplitterVersion),
    #[error(transparent)]
    UnknownCutter(#[from] UnknownCutter),
    #[error(transparent)]
    Cutters(#[from] RegistryError),
    /// Boxed so an `Error` every caller returns stays small enough for a `Result`.
    #[error(transparent)]
    CutterHash(Box<CutterHash>),
    #[error("the @chunk cutter '{name}' version {version} failed to cut this text: {reason}")]
    Cut {
        name: String,
        version: u32,
        reason: String,
    },
    /// A cutter module refused the cut, as the module wrote its refusal.
    #[error("{reason}")]
    ModuleRefused { reason: String },
    /// The ranges a cutter module answered are not a cut of the text.
    #[error("{reason}")]
    InvalidRanges { reason: String },
}

pub type Result<Value> = std::result::Result<Value, Error>;
