//! Block backup export, import and offline checks, and the store dump: the
//! one implementation HTTP, the CLI, FFI and the embedded node call.

#[cfg(not(target_arch = "wasm32"))]
mod access;
#[cfg(not(target_arch = "wasm32"))]
mod car_check;
#[cfg(not(target_arch = "wasm32"))]
mod car_export;
#[cfg(not(target_arch = "wasm32"))]
mod car_import;
mod dump;
mod error;
mod export_gate;
#[cfg(not(target_arch = "wasm32"))]
mod links;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use links::links_of;
mod pending;
#[cfg(not(target_arch = "wasm32"))]
mod store;

#[cfg(not(target_arch = "wasm32"))]
pub use access::may;
#[cfg(not(target_arch = "wasm32"))]
pub use car_check::{InspectedCollection, Inspection, Inspector, Verifier, VerifyFile};
#[cfg(not(target_arch = "wasm32"))]
pub use car_export::{
    compact, export_backup, export_backup_as, read_chain, read_headers, write_end, write_file,
    write_request, write_source, BackupStream, ChainDocs, ChainEntry, ChainHeader, ChainInput,
    ChainRequest, ChainSource, ChainSpool, Emit, ExportOptions, ParentHeader, SpoolSource,
};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use car_import::allowed_in;
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "testing")))]
pub use car_import::GatherCallback;
#[cfg(not(target_arch = "wasm32"))]
pub use car_import::{
    import_backup, import_backup_as, prepare_import, BackupUpload, ImportRun, PendingImport,
    UPLOAD_FRAMES,
};
pub use error::{BackupError, ChainCollections, ChainError, ChainOrder};
pub use export_gate::{ExportGate, ExportStep};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use pending::ImportTurn;
pub(crate) use pending::{awaits_import, release, ImportTurns, IMPORT_TURN};
#[cfg(not(target_arch = "wasm32"))]
pub use storage::{ListedStoreBackup, StoreBackup};
#[cfg(not(target_arch = "wasm32"))]
pub use store::{create_store_backup_as, list_store_backups_as, purge_store_backups_as};
