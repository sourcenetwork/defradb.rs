//! Blob values written as a stream.
//!
//! `defra_blob_writer_open` answers with a writer's ID. The caller writes the
//! value in chunks of any size, and finishing answers its `{hash, size}`,
//! which a write of the same identity names it by. `defra_blob_writer_edit`
//! starts from a stored value.

use std::ffi::c_char;
use std::sync::Arc;

use crate::api::blob::DefraBlobEditOptions;
use crate::request::Request;
use crate::state::{BlobStreamHandle, BlobStreamState, NodeHandle, OpenBlob, BLOB_WRITERS, NODES};
use crate::target::{go_string, ERR_INVALID_HANDLE};
use crate::types::DefraResult;
use crate::{ffi_async, ffi_async_ok, ffi_entry, try_ffi};

/// What a call on an ID no open writer has reports.
const ERR_INVALID_WRITER_ID: &str = "invalid blob writer ID";

/// What a call on a writer another call is using reports.
const ERR_WRITER_IN_USE: &str = "blob writer is in use";

/// Opens a writer for the Blob `field` of `collection`, as `identity`.
///
/// # Safety
///
/// `collection` and `field` must be null or valid null-terminated strings.
pub unsafe fn defra_blob_writer_open(
    target: usize,
    collection: *const c_char,
    field: *const c_char,
    identity: usize,
) -> DefraResult {
    ffi_entry! {
        let (collection, field) = (go_string(collection), go_string(field));
        let request = try_ffi!(Request::resolve(target, identity));
        let node = try_ffi!(request.require_node("blob writer"));
        let database = try_ffi!(request.database());
        let context = request.context();
        let writer = crate::call::on_node(node, move || async move {
            database
                .write_blob(&context, &collection, &field)
                .await
                .map_err(|error| error.to_string())
        });
        match writer {
            Ok(stream) => opened(node, OpenBlob::New(Box::new(stream))),
            Err(error) => DefraResult::error(error),
        }
    }
}

/// Opens a writer that changes the Blob `field` of `doc_id`: its value starts with
/// the stored one's first `at` bytes and ends with its bytes from `resume` on.
///
/// # Safety
///
/// `collection`, `doc_id`, `field` and the options' `version` must be null or
/// valid null-terminated strings.
pub unsafe fn defra_blob_writer_edit(
    target: usize,
    collection: *const c_char,
    doc_id: *const c_char,
    field: *const c_char,
    at: u64,
    resume: u64,
    opts: &DefraBlobEditOptions,
) -> DefraResult {
    ffi_entry! {
        let (collection, doc_id, field) =
            (go_string(collection), go_string(doc_id), go_string(field));
        let version = go_string(opts.version);
        let request = try_ffi!(Request::resolve(target, opts.identity));
        let handle = try_ffi!(request.require_node("blob writer"));
        let node = try_ffi!(request.node_handle());
        let scope = try_ffi!(request.node_scope());
        let writer = crate::call::on_node(handle, move || async move {
            let scoped = match &scope.did {
                Some(did) => node.with_identity(did.clone()),
                None => node.anonymous(),
            }
            .with_bearer(scope.bearer.clone());
            let version = (!version.is_empty()).then_some(version.as_str());
            scoped
                .edit_blob(&collection, &doc_id, &field, version, at, resume)
                .await
                .map_err(|error| error.to_string())
        });
        match writer {
            Ok(edit) => opened(handle, OpenBlob::Edit(Box::new(edit))),
            Err(error) => DefraResult::error(error),
        }
    }
}

fn opened(node: NodeHandle, writer: OpenBlob) -> DefraResult {
    let handle = BLOB_WRITERS.insert(node, writer);
    // The node closed in between, and its close swept the writers already.
    if NODES.get(node, |_| ()).is_none() {
        BLOB_WRITERS.remove(handle);
        return DefraResult::error(ERR_INVALID_HANDLE);
    }
    DefraResult::success(handle.to_string())
}

/// Adds `len` bytes to the value of writer `id`. A write that fails ends the
/// value: close the writer and start again.
///
/// # Safety
///
/// `id` must be null or a valid null-terminated string; `bytes` must be null
/// or point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn defra_blob_writer_write(
    id: *const c_char,
    bytes: *const u8,
    len: usize,
) -> DefraResult {
    ffi_entry! {
        let id = go_string(id);
        let (handle, state) = try_ffi!(open_writer(&id));
        if len == 0 {
            return DefraResult::ok();
        }
        if bytes.is_null() {
            return DefraResult::error("bytes is null");
        }
        let chunk = std::slice::from_raw_parts(bytes, len).to_vec();
        ffi_async_ok!(caller, {
            let mut stream = state.take().ok_or_else(|| in_use(&id))?;
            let written = stream.write(chunk).await;
            BLOB_WRITERS.give_back(handle, &state, stream);
            written.map_err(|error| error.to_string())
        })
    }
}

/// Ends the value of writer `id`: status 0 with `{"hash": .., "size": ..}`.
/// The ID is gone afterwards, even on an error, unless another call is using it.
///
/// # Safety
///
/// `id` must be null or a valid null-terminated string.
#[no_mangle]
pub unsafe extern "C" fn defra_blob_writer_finish(id: *const c_char) -> DefraResult {
    ffi_entry! {
        let id = go_string(id);
        let (handle, state) = try_ffi!(open_writer(&id));
        ffi_async!(caller, {
            let stream = state.take().ok_or_else(|| in_use(&id))?;
            BLOB_WRITERS.remove(handle);
            let written = stream.finish().await.map_err(|error| error.to_string())?;
            Ok(serde_json::json!({
                "hash": written.id.to_cid().to_string(),
                "size": written.id.size(),
            })
            .to_string())
        })
    }
}

/// Drops writer `id` and the value it was given. Closing an ID no writer has
/// does nothing.
///
/// # Safety
///
/// `id` must be null or a valid null-terminated string.
#[no_mangle]
pub unsafe extern "C" fn defra_blob_writer_close(id: *const c_char) -> DefraResult {
    ffi_entry! {
        if let Ok(handle) = go_string(id).parse() {
            BLOB_WRITERS.remove(handle);
        }
        DefraResult::ok()
    }
}

type OpenWriter = (BlobStreamHandle, Arc<BlobStreamState<OpenBlob>>);

fn open_writer(id: &str) -> Result<OpenWriter, DefraResult> {
    id.parse()
        .ok()
        .and_then(|handle| Some((handle, BLOB_WRITERS.get(handle)?)))
        .ok_or_else(|| DefraResult::error(format!("{ERR_INVALID_WRITER_ID}. WriterID: {id}")))
}

fn in_use(id: &str) -> String {
    format!("{ERR_WRITER_IN_USE}. WriterID: {id}")
}

#[cfg(test)]
mod tests;
