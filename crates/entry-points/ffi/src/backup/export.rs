use std::ffi::{c_char, c_int};
use std::fs;
use std::io::Write;

use crate::request::Request;
use crate::state::NODES;
use crate::target::{go_string, split_comma_separated};
use crate::types::DefraResult;
use crate::{ffi_async_ok, ffi_entry, try_ffi, ERR_INVALID_NODE_HANDLE};

/// Exports a block backup of the comma-separated `collections` (every
/// collection for null or empty) to the file `filepath`
/// (`defra.backup.car.export`). `format` must be null, empty or "car".
/// Encrypted documents export only with `include_keys` set, their keys
/// written in plaintext. With node access control the caller needs the
/// `backup-export` permission; without it only a node in development mode
/// exports.
///
/// The export runs on the node's pool; the file is written on the caller's
/// thread to `<filepath>.temp` as the export produces it, and renamed once
/// whole, so a failed export never leaves a file at `filepath`.
///
/// # Safety
///
/// Every string must be null or a valid null-terminated string.
pub unsafe fn defra_backup_export(
    node_ptr: usize,
    filepath: *const c_char,
    collections: *const c_char,
    format: *const c_char,
    include_keys: c_int,
    identity_ptr: usize,
) -> DefraResult {
    ffi_entry! {
        let request = try_ffi!(Request::resolve(node_ptr, identity_ptr));
        let node_ptr = try_ffi!(request.require_node("backup export"));
        match go_string(format).to_lowercase().as_str() {
            "" | "car" => {}
            other => return DefraResult::error(format!("unsupported export format: {}", other)),
        }
        let filepath = go_string(filepath);
        let options = db::backup::ExportOptions {
            collections: split_comma_separated(&go_string(collections)),
            include_keys: include_keys != 0,
        };

        let database = try_ffi!(NODES
            .get(node_ptr, |state| state.database.clone())
            .ok_or_else(|| DefraResult::error(ERR_INVALID_NODE_HANDLE)));

        let context = request.context();
        ffi_async_ok!(caller, {
            let stream = db::backup::export_backup_as(&context, &database, options)
                .await
                .map_err(|error| error.to_string())?;
            write_whole(stream, &filepath).await
        })
    }
}

/// Writes `stream` to `<filepath>.temp` and renames it to `filepath` once
/// whole; on any failure, removes the temporary file and leaves none.
async fn write_whole(stream: db::backup::BackupStream, filepath: &str) -> Result<(), String> {
    let temp_path = format!("{}.temp", filepath);
    let written = write_file(stream, &temp_path).await.and_then(|()| {
        fs::rename(&temp_path, filepath).map_err(|e| format!("failed to rename temp file: {}", e))
    });
    if written.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    written
}

/// Writes the export `stream` produces to `path` as it arrives.
async fn write_file(mut stream: db::backup::BackupStream, path: &str) -> Result<(), String> {
    let mut file =
        fs::File::create(path).map_err(|e| format!("failed to create file '{}': {}", path, e))?;
    while let Some(chunk) = stream.next().await.map_err(|error| error.to_string())? {
        file.write_all(&chunk)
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
        let written = write_whole(stream, &path).await;
        assert_eq!(
            written.unwrap_err(),
            "the backup export stopped before it finished"
        );
        assert!(!file.exists());
        assert!(!directory.path().join("backup.car.temp").exists());
    }
}
