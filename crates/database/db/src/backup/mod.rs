//! Block backup export, import and offline checks, and the store dump: the
//! one implementation HTTP, the CLI, FFI and the embedded node call.

#[cfg(not(target_arch = "wasm32"))]
mod access;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
mod car_check;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
mod car_export;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
mod car_import;
mod dump;
mod error;
mod export_gate;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
mod links;
mod pending;
#[cfg(not(target_arch = "wasm32"))]
mod store;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use access::allowed_in;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
pub use car_check::{InspectedCollection, Inspection, Inspector, Verifier, VerifyFile};
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
pub use car_export::{export_backup, export_backup_as, BackupStream, ExportOptions};
#[cfg(all(
    not(target_arch = "wasm32"),
    feature = "car-backup",
    any(test, feature = "testing")
))]
pub use car_import::GatherCallback;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
pub use car_import::{
    import_backup, import_backup_as, prepare_import, BackupUpload, ImportRun, PendingImport,
    UPLOAD_FRAMES,
};
pub use error::BackupError;
pub use export_gate::{ExportGate, ExportStep};
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "car-backup")))]
pub(crate) use pending::ImportTurn;
pub(crate) use pending::{awaits_import, release, ImportTurns, IMPORT_TURN};
#[cfg(not(target_arch = "wasm32"))]
pub use storage::{ListedStoreBackup, StoreBackup};
#[cfg(not(target_arch = "wasm32"))]
pub use store::{create_store_backup_as, list_store_backups_as, purge_store_backups_as};
