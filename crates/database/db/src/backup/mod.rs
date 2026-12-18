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
mod pending;
#[cfg(not(target_arch = "wasm32"))]
mod store;

#[cfg(not(target_arch = "wasm32"))]
pub use car_check::{InspectedCollection, Inspection, Inspector, Verifier, VerifyFile};
#[cfg(not(target_arch = "wasm32"))]
pub use car_export::{export_backup, export_backup_as, BackupStream, ExportOptions};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use car_import::allowed_in;
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "testing")))]
pub use car_import::GatherCallback;
#[cfg(not(target_arch = "wasm32"))]
pub use car_import::{
    import_backup, import_backup_as, prepare_import, BackupUpload, ImportRun, PendingImport,
    UPLOAD_FRAMES,
};
pub use error::BackupError;
pub use export_gate::{ExportGate, ExportStep};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use pending::ImportTurn;
pub(crate) use pending::{awaits_import, release, ImportTurns, IMPORT_TURN};
#[cfg(not(target_arch = "wasm32"))]
pub use storage::{ListedStoreBackup, StoreBackup};
#[cfg(not(target_arch = "wasm32"))]
pub use store::{create_store_backup_as, list_store_backups_as, purge_store_backups_as};
