//! Error types for lens operations.

use thiserror::Error;

/// Result type for lens operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors that can occur during lens operations.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    /// WASM module failed to load.
    #[error("failed to load WASM module: {0}")]
    WasmLoad(String),

    /// WASM module execution failed.
    #[error("WASM transform execution failed: {0}")]
    WasmExecution(String),

    /// A backward call reached a module that exports no `inverse`.
    #[error("WASM transform execution failed: Export `inverse` does not exist")]
    InverseNotExported,

    /// A lens call ran past its sandbox's time for one input document.
    #[error("lens transform ran past its time limit for one document")]
    TimeLimit,

    /// A lens call ran out of its sandbox's fuel for one input document.
    #[error("lens transform ran out of fuel for one document")]
    FuelLimit,

    /// A `@chunk` cutter module ran past its sandbox's time for one input.
    #[error("the @chunk cutter module ran past its time limit for one input")]
    CutTimeLimit,

    /// A `@chunk` cutter module ran out of its sandbox's fuel for one input.
    #[error("the @chunk cutter module ran out of fuel for one input")]
    CutFuelLimit,

    /// Transform not found.
    #[error("transform not found: {0}")]
    TransformNotFound(String),

    /// Invalid lens configuration.
    #[error("invalid lens configuration: {0}")]
    InvalidConfig(String),

    /// A node holds another module under a name and version of a cutter.
    #[error(
        "@chunk cutter {id} is already registered on this node with module {held}, so module {given} cannot take its place. Register this cutter under another name or version, or remove the registered one"
    )]
    CutterConflict {
        id: String,
        held: String,
        given: String,
    },

    /// Schema version not found in history.
    #[error("schema version not found: {0}")]
    SchemaVersionNotFound(String),

    /// JSON serialization/deserialization error.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// IO error (e.g., reading WASM file).
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    /// Pipeline error during document transformation.
    #[error("pipeline error: {0}")]
    Pipeline(String),

    /// File path not allowed (path traversal or HTTP restriction).
    #[error("file path not allowed: {0}")]
    PathNotAllowed(String),

    /// Lens WASM runtime is not compiled in.
    #[error("lens runtime unavailable: rebuild with the wasmtime-runtime feature")]
    RuntimeUnavailable,
}
