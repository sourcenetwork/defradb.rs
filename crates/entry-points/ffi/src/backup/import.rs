use std::ffi::c_char;
use std::fs;
use std::io::Read;

use crate::request::Request;
use crate::state::NODES;
use crate::target::go_string;
use crate::types::DefraResult;
use crate::{ffi_async_ok, ffi_entry, try_ffi, ERR_INVALID_NODE_HANDLE};

/// How many bytes of the file one push hands the import.
const CHUNK: usize = 1 << 20;

/// Imports the block backup at `filepath` (`defra.backup.car.import`). With
/// node access control the caller needs the `backup-import` permission;
/// without it only a node in development mode imports.
///
/// The import runs on the node's pool; the file is read on the caller's
/// thread a chunk at a time as the import takes it. A damaged file fails
/// with the error the import gives; what was merged before it stays merged,
/// and importing the file again finishes it.
///
/// # Safety
///
/// `filepath` must be null or a valid null-terminated string.
pub unsafe fn defra_backup_import(
    node_ptr: usize,
    filepath: *const c_char,
    identity_file: *const c_char,
    passphrase_file: *const c_char,
    identity_ptr: usize,
) -> DefraResult {
    backup_import_with(
        node_ptr,
        filepath,
        identity_file,
        passphrase_file,
        identity_ptr,
        &db::backup::ProcessEnvironment,
    )
}

/// [`defra_backup_import`] over `environment`: a test's own, so no test reads
/// the process's environment under another's feet.
#[doc(hidden)]
pub unsafe fn backup_import_with(
    node_ptr: usize,
    filepath: *const c_char,
    identity_file: *const c_char,
    passphrase_file: *const c_char,
    identity_ptr: usize,
    environment: &dyn db::backup::KeyEnvironment,
) -> DefraResult {
    ffi_entry! {
        let request = try_ffi!(Request::resolve(node_ptr, identity_ptr));
        let node_ptr = try_ffi!(request.require_node("backup import"));
        let filepath = go_string(filepath);
        let passphrase_path = go_string(passphrase_file);
        let identity_file = go_string(identity_file);

        let database = try_ffi!(NODES
            .get(node_ptr, |state| state.database.clone())
            .ok_or_else(|| DefraResult::error(ERR_INVALID_NODE_HANDLE)));

        let context = request.context();
        ffi_async_ok!(caller, {
            // The permission first, and the keys next, both before the import
            // takes its turn: an import writes nothing at all for a caller
            // refused `backup-import`, and nothing either for one whose key
            // cannot be read (`defra.backup.car.access`,
            // `defra.backup.car.encrypt`).
            db::backup::may(
                &context,
                &database,
                acp::nac::NodePermission::BackupImport,
                db::DevelopmentOperation::BackupImport,
            )
            .await
            .map_err(|error| error.to_string())?;
            let identities =
                identities_for(&identity_file, &passphrase_path, environment)
                    .map_err(|error| error.to_string())?;
            // Then the import, which decides again in its own snapshot, and
            // then what the file is, before its first section is read
            // (`defra.backup.car.encrypt`): an encrypted one is decrypted
            // here, so no key reaches the node.
            let upload = db::backup::import_backup_as(&context, &database)
                .await
                .map_err(|error| error.to_string())?;
            let head = head_of(&filepath)?;
            let reading = db::backup::choose(&head, identities).map_err(|e| e.to_string())?;
            match reading {
                db::backup::Reading::Plaintext => {
                    let file = fs::File::open(&filepath)
                        .map_err(|e| format!("failed to open file '{}': {}", filepath, e))?;
                    read_into(file, upload, &filepath).await
                }
                db::backup::Reading::Encrypted(identities) => {
                    read_decrypted(filepath.clone(), identities, upload).await
                }
            }
        })
    }
}

/// The first bytes of the file at `path`, enough to tell an age file from a
/// plaintext backup.
fn head_of(path: &str) -> Result<Vec<u8>, String> {
    let mut head = Vec::with_capacity(db::backup::AGE_MAGIC.len());
    fs::File::open(path)
        .and_then(|file| {
            file.take(db::backup::AGE_MAGIC.len() as u64)
                .read_to_end(&mut head)
        })
        .map_err(|e| format!("failed to open file '{}': {}", path, e))?;
    Ok(head)
}

/// Pushes the plaintext of the encrypted backup at `path` into `upload`, a
/// piece at a time, and finishes it.
async fn read_decrypted(
    path: String,
    identities: db::backup::Identities,
    mut upload: db::backup::BackupUpload,
) -> Result<(), String> {
    let mut plain = db::backup::decrypt(std::path::PathBuf::from(&path), identities);
    while let Some(piece) = plain.next().await.map_err(|error| error.to_string())? {
        upload
            .push(piece)
            .await
            .map_err(|error| error.to_string())?;
    }
    upload.finish().await.map_err(|error| error.to_string())
}

/// Pushes `file` into `upload` a chunk at a time and finishes it.
async fn read_into(
    mut file: fs::File,
    mut upload: db::backup::BackupUpload,
    path: &str,
) -> Result<(), String> {
    loop {
        let mut chunk = vec![0; CHUNK];
        let read = file
            .read(&mut chunk)
            .map_err(|e| format!("failed to read file '{}': {}", path, e))?;
        if read == 0 {
            break;
        }
        chunk.truncate(read);
        upload
            .push(chunk)
            .await
            .map_err(|error| error.to_string())?;
    }
    upload.finish().await.map_err(|error| error.to_string())
}

/// The identities the caller's key options and `environment` name
/// (`defra.backup.car.encrypt.keys`): the process's environment for a real
/// call, a test's own.
pub(crate) fn identities_for(
    identity_file: &str,
    passphrase_path: &str,
    environment: &dyn db::backup::KeyEnvironment,
) -> db::Result<Option<db::backup::Identities>> {
    db::backup::identities_for_with(
        match identity_file.is_empty() {
            true => None,
            false => Some(std::path::PathBuf::from(identity_file)),
        },
        match passphrase_path.is_empty() {
            true => None,
            false => Some(std::path::Path::new(passphrase_path)),
        },
        environment,
    )
}
