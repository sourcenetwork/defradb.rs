use std::ffi::{c_char, c_int};
use std::fs;
use std::io::Write;

use crate::request::Request;
use crate::state::NODES;
use crate::target::{go_string, split_comma_separated};
use crate::types::DefraResult;
use crate::{ffi_async_ok, ffi_entry, try_ffi, ERR_INVALID_NODE_HANDLE};

/// The cipher the export writes with and the keys its parent files are read
/// with, prepared before anything is read or written
/// (`defra.backup.car.encrypt`): an error here is the refusal's own text.
///
/// `has_parents` is whether the export names parent files at all: a full
/// export names none, opens no key, and takes the environment's for neither
/// (`defra.backup.car.encrypt.keys`). `None` is returned for the parents'
/// identities in that case.
///
/// `environment` is the process's for a real call and a test's own for a test,
/// so no test reads the process's environment under another's feet.
pub(crate) fn prepare_keys_with(
    passphrase_path: &str,
    identity_file: &str,
    recipients: &str,
    has_parents: bool,
    environment: &dyn db::backup::KeyEnvironment,
) -> std::result::Result<(Option<db::backup::Cipher>, Option<db::backup::Identities>), String> {
    db::backup::keys_with(
        match passphrase_path.is_empty() {
            true => None,
            false => Some(std::path::Path::new(passphrase_path)),
        },
        match identity_file.is_empty() {
            true => None,
            false => Some(std::path::PathBuf::from(identity_file)),
        },
        &split_comma_separated(recipients),
        has_parents,
        environment,
    )
    .map_err(|error| error.to_string())
}

/// The parent chain `parents` names, its headers read and every file read as a
/// source of the entries the export merges against, each with the keys that
/// open it (`defra.backup.car.encrypt`).
async fn chain(
    paths: &[std::path::PathBuf],
    identities: Option<&db::backup::Identities>,
    pool: Option<&workers::Pool>,
) -> Result<Option<db::backup::ChainInput>, db::Error> {
    if paths.is_empty() {
        return Ok(None);
    }
    Ok(Some(db::backup::read_chain(paths, identities, pool).await?))
}

/// Exports a block backup of the comma-separated `collections` (every
/// collection for null or empty) to the file `filepath`
/// (`defra.backup.car.export`). `parents` names the chain of parent files,
/// comma-separated and full backup first, for an incremental backup
/// (`defra.backup.car.incremental`); null or empty writes a full one. `format`
/// must be null, empty or "car". Encrypted documents export only with
/// `include_keys` set, their keys written in plaintext. An encrypted file
/// carries them by default (`defra.backup.car.encrypt`). `identity_file` is
/// the age identity file that opens encrypted parents. With node access
/// control the caller needs the `backup-export` permission; without it only a
/// node in development mode exports.
///
/// The export runs on the node's pool; the file is written on the caller's
/// thread to `<filepath>.temp` as the export produces it, and renamed once
/// whole, so a failed export never leaves a file at `filepath`.
///
/// # Safety
///
/// Every string must be null or a valid null-terminated string.
#[allow(
    clippy::too_many_arguments,
    reason = "the C ABI's entry point: one argument per option, a Go caller's struct laid out"
)]
pub unsafe fn defra_backup_export(
    node_ptr: usize,
    filepath: *const c_char,
    collections: *const c_char,
    format: *const c_char,
    include_keys: c_int,
    parents: *const c_char,
    recipients: *const c_char,
    passphrase_file: *const c_char,
    identity_file: *const c_char,
    identity_ptr: usize,
) -> DefraResult {
    backup_export_with(
        node_ptr,
        filepath,
        collections,
        format,
        include_keys,
        parents,
        recipients,
        passphrase_file,
        identity_file,
        identity_ptr,
        &db::backup::ProcessEnvironment,
    )
}

/// [`defra_backup_export`] over `environment`: a test's own, so no test reads
/// the process's environment under another's feet.
#[doc(hidden)]
#[allow(
    clippy::too_many_arguments,
    reason = "the C ABI's entry point's arguments, and the environment a test gives"
)]
pub unsafe fn backup_export_with(
    node_ptr: usize,
    filepath: *const c_char,
    collections: *const c_char,
    format: *const c_char,
    include_keys: c_int,
    parents: *const c_char,
    recipients: *const c_char,
    passphrase_file: *const c_char,
    identity_file: *const c_char,
    identity_ptr: usize,
    environment: &dyn db::backup::KeyEnvironment,
) -> DefraResult {
    ffi_entry! {
        let request = try_ffi!(Request::resolve(node_ptr, identity_ptr));
        let node_ptr = try_ffi!(request.require_node("backup export"));
        match go_string(format).to_lowercase().as_str() {
            "" | "car" => {}
            other => return DefraResult::error(format!("unsupported export format: {}", other)),
        }
        let filepath = go_string(filepath);
        let parents: Vec<std::path::PathBuf> = split_comma_separated(&go_string(parents))
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect();
        let passphrase_path = go_string(passphrase_file);
        let identity_file = go_string(identity_file);
        let recipients = go_string(recipients);
        let options = db::backup::ExportOptions {
            collections: split_comma_separated(&go_string(collections)),
            include_keys: include_keys != 0,
            ..Default::default()
        };

        let database = try_ffi!(NODES
            .get(node_ptr, |state| state.database.clone())
            .ok_or_else(|| DefraResult::error(ERR_INVALID_NODE_HANDLE)));

        let context = request.context();
        ffi_async_ok!(caller, {
            let mut options = options;
            // The permission first, the keys and the parent files after: a
            // caller without `backup-export` never has a key file it names
            // opened, nor a parent (`defra.backup.car.access`).
            db::backup::may(
                &context,
                &database,
                acp::nac::NodePermission::BackupExport,
                db::DevelopmentOperation::BackupExport,
            )
            .await
            .map_err(|error| error.to_string())?;
            // The keys next, prepared before the export's first byte
            // (`defra.backup.car.encrypt`).
            let (cipher, parent_identities) = prepare_keys_with(
                &passphrase_path,
                &identity_file,
                &recipients,
                !parents.is_empty(),
                environment,
            )?;
            // An encrypted file carries the encryption blocks by default: its
            // keys are sealed by the file's own encryption
            // (`defra.backup.car.encrypt`).
            options.include_keys |= cipher.is_some();
            options.parent = chain(&parents, parent_identities.as_ref(), database.pool())
                .await
                .map_err(|error| error.to_string())?;
            let stream = db::backup::export_backup_as(&context, &database, options)
                .await
                .map_err(|error| error.to_string())?;
            write_whole(stream, &filepath, cipher.as_ref(), database.pool()).await
        })
    }
}

/// Writes `stream` to `<filepath>.temp`, plaintext or encrypted to `cipher` as
/// it arrives, and renames it to `filepath` once whole; on any failure,
/// removes the temporary file and leaves none.
async fn write_whole(
    stream: db::backup::BackupStream,
    filepath: &str,
    cipher: Option<&db::backup::Cipher>,
    pool: Option<&workers::Pool>,
) -> Result<(), String> {
    let temp_path = format!("{}.temp", filepath);
    let written = write_file(stream, &temp_path, cipher, pool)
        .await
        .and_then(|()| {
            fs::rename(&temp_path, filepath)
                .map_err(|e| format!("failed to rename temp file: {}", e))
        });
    if written.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    written
}

/// Writes the export `stream` produces to `path` as it arrives.
async fn write_file(
    mut stream: db::backup::BackupStream,
    path: &str,
    cipher: Option<&db::backup::Cipher>,
    pool: Option<&workers::Pool>,
) -> Result<(), String> {
    let mut file =
        fs::File::create(path).map_err(|e| format!("failed to create file '{}': {}", path, e))?;
    let mut encrypted = match cipher {
        Some(cipher) => Some(
            db::backup::encrypt(pool, cipher)
                .await
                .map_err(|error| error.to_string())?,
        ),
        None => None,
    };
    while let Some(chunk) = stream.next().await.map_err(|error| error.to_string())? {
        let bytes = match &mut encrypted {
            Some(encrypted) => encrypted
                .write(chunk)
                .await
                .map_err(|error| error.to_string())?,
            None => chunk,
        };
        file.write_all(&bytes)
            .map_err(|e| format!("failed to write file '{}': {}", path, e))?;
    }
    if let Some(encrypted) = encrypted {
        let bytes = encrypted
            .finish()
            .await
            .map_err(|error| error.to_string())?;
        file.write_all(&bytes)
            .map_err(|e| format!("failed to write file '{}': {}", path, e))?;
    }
    file.sync_all()
        .map_err(|e| format!("failed to write file '{}': {}", path, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An export that fails after its first byte leaves neither the file nor
    /// its temporary one.
    #[nuclei::test]
    async fn an_export_cut_off_after_its_first_byte_leaves_no_file() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("backup.car");
        let path = file.to_string_lossy().into_owned();
        let stream = db::backup::BackupStream::cut_after(b"first bytes".to_vec());
        let written = write_whole(stream, &path, None, None).await;
        assert_eq!(
            written.unwrap_err(),
            "the backup export stopped before it finished"
        );
        assert!(!file.exists());
        assert!(!directory.path().join("backup.car.temp").exists());
    }
}
