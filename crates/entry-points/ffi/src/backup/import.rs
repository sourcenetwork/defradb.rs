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
    identity_ptr: usize,
) -> DefraResult {
    ffi_entry! {
        let request = try_ffi!(Request::resolve(node_ptr, identity_ptr));
        let node_ptr = try_ffi!(request.require_node("backup import"));
        let filepath = go_string(filepath);

        let database = try_ffi!(NODES
            .get(node_ptr, |state| state.database.clone())
            .ok_or_else(|| DefraResult::error(ERR_INVALID_NODE_HANDLE)));

        let context = request.context();
        ffi_async_ok!(caller, {
            // The import first: it is refused to a caller without
            // `backup-import` before the file is opened, so whether the file
            // exists is not told to one.
            let upload = db::backup::import_backup_as(&context, &database)
                .await
                .map_err(|error| error.to_string())?;
            let file = fs::File::open(&filepath)
                .map_err(|e| format!("failed to open file '{}': {}", filepath, e))?;
            read_into(file, upload, &filepath).await
        })
    }
}

/// Pushes `file` into `upload` a chunk at a time and finishes it.
async fn read_into(
    mut file: fs::File,
    mut upload: db::backup::BackupUpload,
    path: &str,
) -> Result<(), String> {
    loop {
        let mut chunk = vec![0; CHUNK];
        let read = match file.read(&mut chunk) {
            Ok(read) => read,
            Err(error) => {
                upload.abort().await;
                return Err(format!("failed to read file '{}': {}", path, error));
            }
        };
        if read == 0 {
            break;
        }
        chunk.truncate(read);
        if let Err(error) = upload.push(chunk).await {
            upload.abort().await;
            return Err(error.to_string());
        }
    }
    upload.finish().await.map_err(|error| error.to_string())
}
