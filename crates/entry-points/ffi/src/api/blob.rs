//! Writing and reading Blob values as a stream.

use std::ffi::{c_char, c_int};

use super::{options, zero_default};
use crate::types::DefraResult;
use crate::{blob_reader, blob_writer};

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

/// Options of `defra_blob_writer_edit`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefraBlobEditOptions {
    /// The commit of the document whose value is changed; null for the current one.
    pub version: *const c_char,
    /// The caller's identity (0 for none). Only a write of the same identity
    /// may name the value.
    pub identity: usize,
}

zero_default!(DefraBlobEditOptions);

/// Opens a writer that changes a part of a stored value, and answers with its
/// ID: the new value is the old one's bytes before `at`, the written bytes,
/// and the old one's bytes from `resume` on. `at` and `resume` of 0 and the
/// value's size replace it all; both equal inserts. The ID is for
/// `defra_blob_writer_write`, `defra_blob_writer_finish` and
/// `defra_blob_writer_close`.
///
/// # Safety
///
/// `collection`, `doc_id`, `field` and the options' `version` must be null or
/// valid null-terminated strings; `opts` must be null or point to `opts_size`
/// readable bytes.
#[no_mangle]
pub unsafe extern "C" fn defra_blob_writer_edit_sized(
    target: usize,
    collection: *const c_char,
    doc_id: *const c_char,
    field: *const c_char,
    at: u64,
    resume: u64,
    opts: *const DefraBlobEditOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    blob_writer::defra_blob_writer_edit(target, collection, doc_id, field, at, resume, &opts)
}

/// Options of `defra_blob_reader_open`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefraBlobReaderOptions {
    /// The commit of the document to read the value at; null for now.
    pub version: *const c_char,
    /// The caller's identity (0 for none).
    pub identity: usize,
    /// Pieces to fetch ahead of a read: 0 for the node's setting, -1 for none.
    pub read_ahead: c_int,
    /// Reserved, so the struct has no padding: always zero.
    pub _reserved0: u32,
}

zero_default!(DefraBlobReaderOptions);

/// Opens a reader on the value the Blob `field` of `doc_id` in `collection`
/// holds: status 0 with `{"id": .., "hash": .., "size": ..}`. The ID is for
/// `defra_blob_reader_read`, `defra_blob_reader_seek` and
/// `defra_blob_reader_close`.
///
/// # Safety
///
/// `collection`, `doc_id`, `field` and the options' `version` must be null or
/// valid null-terminated strings; `opts` must be null or point to `opts_size`
/// readable bytes.
#[no_mangle]
pub unsafe extern "C" fn defra_blob_reader_open_sized(
    target: usize,
    collection: *const c_char,
    doc_id: *const c_char,
    field: *const c_char,
    opts: *const DefraBlobReaderOptions,
    opts_size: u32,
) -> DefraResult {
    let opts = options!(opts, opts_size);
    blob_reader::defra_blob_reader_open(target, collection, doc_id, field, &opts)
}
