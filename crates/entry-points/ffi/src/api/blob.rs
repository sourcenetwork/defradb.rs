//! Writing Blob values as a stream.

use std::ffi::c_char;

use super::{options, zero_default};
use crate::blob_writer;
use crate::types::DefraResult;

/// Options of `defra_blob_writer_open`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefraBlobWriterOptions {
    /// The caller's identity (0 for none). Only a write of the same identity
    /// may name the value.
    pub identity: usize,
}

zero_default!(DefraBlobWriterOptions);

/// Opens a writer for the Blob `field` of `collection` and answers with its
/// ID, for `defra_blob_writer_write`, `defra_blob_writer_finish` and
/// `defra_blob_writer_close`.
///
/// # Safety
///
/// `collection` and `field` must be null or valid null-terminated strings;
/// `opts` must be null or point to `opts_size` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn defra_blob_writer_open_sized(
    target: usize,
    collection: *const c_char,
    field: *const c_char,
    opts: *const DefraBlobWriterOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    blob_writer::defra_blob_writer_open(target, collection, field, opts.identity)
}
