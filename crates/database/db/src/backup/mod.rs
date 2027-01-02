//! Block backup export, import and offline checks, and the store dump: the
//! one implementation HTTP, the CLI, FFI and the embedded node call.

/// A definition first stored by an import, marked in the same transaction
/// as the definition. A retry can finish its metadata before activation.
pub(crate) fn imported_definition_key(version_id: &str) -> Vec<u8> {
    format!("/backup/definition/{version_id}").into_bytes()
}

/// The key marking a collection an import activated, by its collection ID:
/// its value is the version ID it activated. A served version of such a
/// collection may reconcile relation metadata a later chain file or a
/// corrected retry supplies; a version the operator declared has no mark
/// (`defra.backup.car.import.relations`).
pub(crate) fn activated_collection_key(collection_id: &str) -> Vec<u8> {
    format!("/backup/activated/collection/{collection_id}").into_bytes()
}

#[cfg(not(target_arch = "wasm32"))]
mod access;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
mod car_check;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
mod car_export;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
mod car_import;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
mod crypt;
mod dump;
mod error;
mod export_gate;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
mod links;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
pub(crate) use links::links_of;
mod pending;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
pub(crate) mod seal;
#[cfg(not(target_arch = "wasm32"))]
mod store;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use access::allowed_in;
#[cfg(not(target_arch = "wasm32"))]
pub use access::may;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
pub use car_check::{InspectedCollection, Inspection, Inspector, Verifier, VerifyFile};
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
pub use car_export::{
    compact, export_backup, export_backup_as, file_sources, read_chain, read_headers, write_end,
    write_file, write_request, write_source, BackupStream, ChainDocs, ChainEntry, ChainHeader,
    ChainInput, ChainRequest, ChainSource, ChainSpool, Emit, ExportOptions, ParentHeader,
    SpoolSource,
};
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
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
pub use crypt::{
    choose, choose_chain, decrypt, decrypt_all, encrypt, encrypt_all, environment_passphrase,
    environment_passphrase_with, identities_for, identities_for_with, identity_path,
    identity_path_with, is_encrypted, keys, keys_with, passphrase, Cipher, Decrypted, Encrypted,
    Identities, KeyEnvironment, ProcessEnvironment, Reading, AGE_MAGIC,
};
pub use error::{BackupError, ChainCollections, ChainError, ChainOrder};
pub use export_gate::{ExportGate, ExportStep};
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "car-backup")))]
pub(crate) use pending::ImportTurn;
pub(crate) use pending::{awaits_import, release, ImportTurns, IMPORT_TURN};
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
pub use seal::{
    refusal as seal_refusal, seal_with, verify as verify_seal, verify_as as verify_seal_as,
    NodeSigner,
};
#[cfg(not(target_arch = "wasm32"))]
pub use storage::{ListedStoreBackup, StoreBackup};
#[cfg(not(target_arch = "wasm32"))]
pub use store::{create_store_backup_as, list_store_backups_as, purge_store_backups_as};
