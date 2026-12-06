/// Why a backup export, a backup import or a store dump failed. HTTP, the
/// CLI, FFI and the embedded node all report these texts unchanged.
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    /// The import input could not be read as JSON.
    #[error("failed to parse JSON: {0}")]
    ImportJson(#[source] serde_json::Error),
    /// The export could not read or write its documents.
    #[error("{0}")]
    Export(String),
    /// The import could not read its file or save a document.
    #[error("{0}")]
    Import(String),
    /// The store could not be read.
    #[error("{action}: {source}")]
    Dump {
        action: &'static str,
        source: storage::Error,
    },
}
