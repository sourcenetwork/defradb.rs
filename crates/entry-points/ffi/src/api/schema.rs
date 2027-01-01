//! Views, lenses, backups and the store dump.

use std::ffi::{c_char, c_int};

use super::{collection, options, zero_default};
use crate::types::DefraResult;
use crate::{backup, dump, lens, view};

/// Options of `defra_view_add`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefraViewAddOptions {
    /// The caller's identity (0 for none).
    pub identity: usize,
    /// The CID of a lens to apply to the view's rows (null or empty for none).
    pub transform_cid: *const c_char,
}

/// Options of `defra_view_refresh`. With no collection chosen, every view is
/// refreshed.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefraViewRefreshOptions {
    /// The caller's identity (0 for none).
    pub identity: usize,
    /// Collection name.
    pub collection_name: *const c_char,
    /// Collection version ID.
    pub collection_version_id: *const c_char,
    /// Collection ID.
    pub collection_id: *const c_char,
    /// Include inactive collection versions (1=true, 0=false).
    pub collection_get_inactive: c_int,
    /// Reserved, so the struct has no padding: leave it zero. Short of a C API
    /// break (`c-api:break`), it never becomes a field and new fields go last.
    pub _reserved0: u32,
}

/// Options of `defra_view_list`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefraViewListOptions {
    /// The caller's identity (0 for none).
    pub identity: usize,
    /// The name of the one view to list (null or empty for every view).
    pub collection_name: *const c_char,
}

/// Options of the three lens calls.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefraLensOptions {
    /// The caller's identity (0 for none).
    pub identity: usize,
}

/// Options of `defra_backup_export`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefraBackupExportOptions {
    /// The caller's identity (0 for none).
    pub identity: usize,
    /// Comma-separated collections to export (null or empty for every one).
    pub collections: *const c_char,
    /// The format: null, empty or "car", the only one.
    pub format: *const c_char,
    /// Unused since exports became block backups, which have no layout to
    /// choose; kept so the fields after it keep their offsets.
    pub pretty: c_int,
    /// Reserved, so the struct has no padding: leave it zero. Short of a C API
    /// break (`c-api:break`), it never becomes a field and new fields go last.
    pub _reserved0: u32,
    /// Write encrypted documents' keys into the backup in plaintext
    /// (1=true, 0=false); without it an export that reaches an encrypted
    /// document is refused.
    pub include_keys: c_int,
    /// Reserved, so the struct has no padding: leave it zero.
    pub _reserved1: u32,
    /// Comma-separated paths of the parent chain, full backup first, for an
    /// incremental backup (`defra.backup.car.incremental`); null or empty for
    /// a full one.
    pub parents: *const c_char,
    /// Comma-separated `age1…` recipients the file is encrypted to as it is
    /// written (`defra.backup.car.encrypt.recipients`); null or empty for a
    /// plaintext file.
    pub recipients: *const c_char,
    /// The passphrase file that encrypts the file as it is written
    /// (`defra.backup.car.encrypt.passphrase`); null for none, and never with
    /// `recipients`.
    pub passphrase_file: *const c_char,
    /// The age identity file that opens the parent files of an incremental
    /// whose parents are encrypted (`defra.backup.car.encrypt.keys`); null for
    /// none, and `DEFRA_BACKUP_IDENTITY` when neither the identity nor the
    /// passphrase is given.
    pub identity_file: *const c_char,
}

/// Options of `defra_backup_import`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefraBackupImportOptions {
    /// The caller's identity (0 for none).
    pub identity: usize,
    /// The age identity file that opens an encrypted backup
    /// (`defra.backup.car.encrypt.keys`); null for none.
    pub identity_file: *const c_char,
    /// The passphrase file that opens an encrypted backup
    /// (`defra.backup.car.encrypt.passphrase`); null for none.
    pub passphrase_file: *const c_char,
}

/// Options of `defra_store_backup_create`, `defra_store_backup_list` and
/// `defra_store_backup_purge`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefraStoreBackupOptions {
    /// The caller's identity (0 for none).
    pub identity: usize,
}

/// Options of `defra_print_dump`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefraPrintDumpOptions {
    /// The caller's identity (0 for none).
    pub identity: usize,
}

zero_default!(
    DefraViewAddOptions,
    DefraViewRefreshOptions,
    DefraViewListOptions,
    DefraLensOptions,
    DefraBackupExportOptions,
    DefraBackupImportOptions,
    DefraStoreBackupOptions,
    DefraPrintDumpOptions,
);

/// Adds a view: the collection `sdl` defines, whose documents `query`
/// answers.
///
/// # Safety
///
/// Every string must be null or a valid null-terminated string; `opts` must
/// be null or point to `opts_size` readable bytes whose strings are valid.
#[no_mangle]
pub unsafe extern "C" fn defra_view_add_sized(
    target: usize,
    query: *const c_char,
    sdl: *const c_char,
    opts: *const DefraViewAddOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    view::defra_view_add(target, query, sdl, opts.transform_cid, opts.identity)
}

/// Refreshes the materialized views the options choose.
///
/// # Safety
///
/// As [`defra_view_add_sized`].
#[no_mangle]
pub unsafe extern "C" fn defra_view_refresh_sized(
    target: usize,
    opts: *const DefraViewRefreshOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    let chosen = collection(
        opts.collection_name,
        opts.collection_version_id,
        opts.collection_id,
        opts.collection_get_inactive,
        0,
    );
    view::defra_view_refresh(target, chosen, opts.identity)
}

/// Lists the views with an active version, with their build action and
/// status, or only the view the options name.
///
/// # Safety
///
/// As [`defra_view_add_sized`].
#[no_mangle]
pub unsafe extern "C" fn defra_view_list_sized(
    target: usize,
    opts: *const DefraViewListOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    view::defra_view_list(target, opts.collection_name, opts.identity)
}

/// Adds the lens `config` describes, and answers with its CID.
///
/// # Safety
///
/// As [`defra_view_add_sized`].
#[no_mangle]
pub unsafe extern "C" fn defra_lens_add_sized(
    target: usize,
    config: *const c_char,
    opts: *const DefraLensOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    lens::defra_lens_add(target, opts.identity, config)
}

/// Lists the lenses.
///
/// # Safety
///
/// As [`defra_view_add_sized`].
#[no_mangle]
pub unsafe extern "C" fn defra_lens_list_sized(
    target: usize,
    opts: *const DefraLensOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    lens::defra_lens_list(target, opts.identity)
}

/// Sets the migration from collection version `src` to `dst` to the lens
/// `config` describes.
///
/// # Safety
///
/// As [`defra_view_add_sized`].
#[no_mangle]
pub unsafe extern "C" fn defra_lens_set_sized(
    target: usize,
    src: *const c_char,
    dst: *const c_char,
    config: *const c_char,
    opts: *const DefraLensOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    lens::defra_lens_set(target, opts.identity, src, dst, config)
}

/// Exports a block backup of the collections the options name to the file
/// `filepath`.
///
/// # Safety
///
/// As [`defra_view_add_sized`].
#[no_mangle]
pub unsafe extern "C" fn defra_backup_export_sized(
    target: usize,
    filepath: *const c_char,
    opts: *const DefraBackupExportOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    backup::defra_backup_export(
        target,
        filepath,
        opts.collections,
        opts.format,
        opts.include_keys,
        opts.parents,
        opts.recipients,
        opts.passphrase_file,
        opts.identity_file,
        opts.identity,
    )
}

/// Imports the block backup in the file `filepath`.
///
/// # Safety
///
/// As [`defra_view_add_sized`].
#[no_mangle]
pub unsafe extern "C" fn defra_backup_import_sized(
    target: usize,
    filepath: *const c_char,
    opts: *const DefraBackupImportOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    backup::defra_backup_import(
        target,
        filepath,
        opts.identity_file,
        opts.passphrase_file,
        opts.identity,
    )
}

/// Backs the node's whole store up into its backup directory
/// (`defra.backup.store.create`), and answers the backup as JSON.
///
/// # Safety
///
/// `opts` must be null or point to `opts_size` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn defra_store_backup_create_sized(
    target: usize,
    opts: *const DefraStoreBackupOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    backup::defra_store_backup_create(target, opts.identity)
}

/// Answers every backup in the node's backup directory as a JSON array,
/// oldest first (`defra.backup.store.list`).
///
/// # Safety
///
/// As [`defra_store_backup_create_sized`].
#[no_mangle]
pub unsafe extern "C" fn defra_store_backup_list_sized(
    target: usize,
    opts: *const DefraStoreBackupOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    backup::defra_store_backup_list(target, opts.identity)
}

/// Deletes every backup in the node's backup directory but the `keep`
/// newest (`defra.backup.store.purge`).
///
/// # Safety
///
/// As [`defra_store_backup_create_sized`].
#[no_mangle]
pub unsafe extern "C" fn defra_store_backup_purge_sized(
    target: usize,
    keep: u64,
    opts: *const DefraStoreBackupOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    backup::defra_store_backup_purge(target, keep, opts.identity)
}

/// Logs every key of the node's store, with its value's size. Unwise on a
/// large database.
///
/// # Safety
///
/// `opts` must be null or point to `opts_size` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn defra_print_dump_sized(
    target: usize,
    opts: *const DefraPrintDumpOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    dump::defra_print_dump(target, opts.identity)
}
