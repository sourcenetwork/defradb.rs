//! Blob values read as a stream.
//!
//! `defra_blob_reader_open` checks once that the caller may read the value and
//! answers with a reader's ID. Reads go on from where the last one ended, and
//! a seek moves that place.

use std::ffi::c_char;
use std::sync::Arc;

use defra_node::BlobSeekReader;

use crate::api::blob::DefraBlobReaderOptions;
use crate::request::Request;
use crate::state::{BlobStreamHandle, BlobStreamState, BLOB_READERS, NODES};
use crate::target::{go_string, ERR_INVALID_HANDLE};
use crate::types::DefraResult;
use crate::{ffi_entry, try_ffi};

/// What a call on an ID no open reader has reports.
const ERR_INVALID_READER_ID: &str = "invalid blob reader ID";

/// What a call on a reader another call is using reports.
const ERR_READER_IN_USE: &str = "blob reader is in use";

/// Opens a reader on the Blob `field` of `doc_id`, as the options' identity.
///
/// # Safety
///
/// `collection`, `doc_id`, `field` and the options' `version` must be null or
/// valid null-terminated strings.
pub unsafe fn defra_blob_reader_open(
    target: usize,
    collection: *const c_char,
    doc_id: *const c_char,
    field: *const c_char,
    opts: &DefraBlobReaderOptions,
) -> DefraResult {
    ffi_entry! {
        let (collection, doc_id) = (go_string(collection), go_string(doc_id));
        let (field, version) = (go_string(field), go_string(opts.version));
        let read_ahead = opts.read_ahead;
        if read_ahead < -1 {
            return DefraResult::error(format!("read_ahead must be -1 or more, got {read_ahead}"));
        }
        let request = try_ffi!(Request::resolve(target, opts.identity));
        let handle = try_ffi!(request.require_node("blob reader"));
        let node = try_ffi!(request.node_handle());
        let scope = try_ffi!(request.node_scope());
        let opened = crate::call::on_node(handle, move || async move {
            let scoped = match &scope.did {
                Some(did) => node.with_identity(did.clone()),
                None => node.anonymous(),
            }
            .with_bearer(scope.bearer.clone());
            let version = (!version.is_empty()).then_some(version.as_str());
            scoped
                .read_blob(&collection, &doc_id, &field, version)
                .await
                .map_err(|error| error.to_string())
        });
        let reader = match opened {
            Ok(reader) => match read_ahead {
                0 => reader,
                pieces => reader.with_read_ahead(usize::try_from(pieces).unwrap_or(0)),
            },
            Err(error) => return DefraResult::error(error),
        };
        let (hash, size) = (reader.hash().to_owned(), reader.size());
        let id = BLOB_READERS.insert(handle, reader);
        // The node closed in between, and its close swept the readers already.
        if NODES.get(handle, |_| ()).is_none() {
            BLOB_READERS.remove(id);
            return DefraResult::error(ERR_INVALID_HANDLE);
        }
        DefraResult::success(
            serde_json::json!({ "id": id.to_string(), "hash": hash, "size": size }).to_string(),
        )
    }
}

/// Reads up to `len` bytes into `buffer` from where reader `id` stands: status
/// 0 with how many, `0` at the end of the value. A read may answer fewer than
/// `len` only at the end. One that fails moves nothing, so it may be tried again.
///
/// # Safety
///
/// `id` must be null or a valid null-terminated string; `buffer` must be null
/// or point to `len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn defra_blob_reader_read(
    id: *const c_char,
    buffer: *mut u8,
    len: usize,
) -> DefraResult {
    ffi_entry! {
        let id = go_string(id);
        let (handle, state) = try_ffi!(open_reader(&id));
        if len == 0 {
            return DefraResult::success("0");
        }
        if buffer.is_null() {
            return DefraResult::error("buffer is null");
        }
        let read = crate::call::wait(async move {
            let mut reader = state.take().ok_or_else(|| in_use(&id))?;
            let read = reader.read(len as u64).await;
            BLOB_READERS.give_back(handle, &state, reader);
            read.map_err(|error| error.to_string())
        });
        match read {
            Ok(bytes) => {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len().min(len));
                DefraResult::success(bytes.len().to_string())
            }
            Err(error) => DefraResult::error(error),
        }
    }
}

/// Moves reader `id` to byte `position` of the value. A read from past the end
/// answers `0`.
///
/// # Safety
///
/// `id` must be null or a valid null-terminated string.
#[no_mangle]
pub unsafe extern "C" fn defra_blob_reader_seek(id: *const c_char, position: u64) -> DefraResult {
    ffi_entry! {
        let id = go_string(id);
        let (handle, state) = try_ffi!(open_reader(&id));
        let Some(mut reader) = state.take() else {
            return DefraResult::error(in_use(&id));
        };
        reader.seek(position);
        BLOB_READERS.give_back(handle, &state, reader);
        DefraResult::ok()
    }
}

/// Closes reader `id` and stops what it was fetching. Closing an ID no reader
/// has does nothing.
///
/// # Safety
///
/// `id` must be null or a valid null-terminated string.
#[no_mangle]
pub unsafe extern "C" fn defra_blob_reader_close(id: *const c_char) -> DefraResult {
    ffi_entry! {
        if let Ok(handle) = go_string(id).parse() {
            BLOB_READERS.remove(handle);
        }
        DefraResult::ok()
    }
}

type OpenReader = (BlobStreamHandle, Arc<BlobStreamState<BlobSeekReader>>);

fn open_reader(id: &str) -> Result<OpenReader, DefraResult> {
    id.parse()
        .ok()
        .and_then(|handle| Some((handle, BLOB_READERS.get(handle)?)))
        .ok_or_else(|| DefraResult::error(format!("{ERR_INVALID_READER_ID}. ReaderID: {id}")))
}

fn in_use(id: &str) -> String {
    format!("{ERR_READER_IN_USE}. ReaderID: {id}")
}

#[cfg(test)]
mod tests;
