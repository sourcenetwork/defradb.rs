//! Store backups (`defra.backup.store`): the node's whole store, backed up
//! into the backup directory its `backup_dir` option names, listed and
//! purged there. With node access control the caller needs the
//! `backup-store` permission; without it only a node in development mode
//! serves them. Each runs on the node's pool, and copies on its blocking
//! threads.

use crate::request::Request;
use crate::types::DefraResult;
use crate::{ffi_async, ffi_async_ok, ffi_entry, try_ffi};

/// Backs the node's store up and answers the backup as JSON:
/// `{"id", "createdAt", "files", "bytes"}`, or `{"id", "error"}` when its
/// description cannot be read.
pub fn defra_store_backup_create(node_ptr: usize, identity_ptr: usize) -> DefraResult {
    ffi_entry! {
        let request = try_ffi!(Request::resolve(node_ptr, identity_ptr));
        let node = try_ffi!(request.require_node("store backup create"));
        let database = try_ffi!(request.database());
        let context = request.context();
        ffi_async!(node, {
            let backup = db::backup::create_store_backup_as(&context, &database)
                .await
                .map_err(|error| error.to_string())?;
            serde_json::to_string(&backup)
                .map_err(|error| format!("failed to serialize result: {}", error))
        })
    }
}

/// Answers every backup in the node's backup directory as a JSON array,
/// oldest first; one whose description cannot be read is `{"id", "error"}`.
pub fn defra_store_backup_list(node_ptr: usize, identity_ptr: usize) -> DefraResult {
    ffi_entry! {
        let request = try_ffi!(Request::resolve(node_ptr, identity_ptr));
        let node = try_ffi!(request.require_node("store backup list"));
        let database = try_ffi!(request.database());
        let context = request.context();
        ffi_async!(node, {
            let backups = db::backup::list_store_backups_as(&context, &database)
                .await
                .map_err(|error| error.to_string())?;
            serde_json::to_string(&backups)
                .map_err(|error| format!("failed to serialize result: {}", error))
        })
    }
}

/// Deletes every backup in the node's backup directory but the `keep`
/// newest.
pub fn defra_store_backup_purge(node_ptr: usize, keep: u64, identity_ptr: usize) -> DefraResult {
    ffi_entry! {
        let request = try_ffi!(Request::resolve(node_ptr, identity_ptr));
        let node = try_ffi!(request.require_node("store backup purge"));
        let database = try_ffi!(request.database());
        let context = request.context();
        let keep = usize::try_from(keep).unwrap_or(usize::MAX);
        ffi_async_ok!(node, {
            db::backup::purge_store_backups_as(&context, &database, keep)
                .await
                .map_err(|error| error.to_string())
        })
    }
}
