use std::ffi::CString;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use defra_core::BlobValue;
use serde_json::json;

use super::*;
use crate::test_support::{add_collection, close, cstr, err, node, ok, ok_json, query};
use crate::txn::{defra_transaction_create, defra_transaction_discard};

const SDL: &str = "type Recording { title: String audio: Blob }";

fn recordings() -> usize {
    let node = node();
    add_collection(node, SDL);
    node
}

fn try_open(target: usize, field: &str) -> DefraResult {
    let (collection, field) = (cstr("Recording"), cstr(field));
    unsafe { defra_blob_writer_open(target, collection.as_ptr(), field.as_ptr(), 0) }
}

fn open(node: usize) -> CString {
    cstr(&ok(try_open(node, "audio")))
}

fn write(id: &CString, bytes: &[u8]) -> DefraResult {
    unsafe { defra_blob_writer_write(id.as_ptr(), bytes.as_ptr(), bytes.len()) }
}

fn finish(id: &CString) -> DefraResult {
    unsafe { defra_blob_writer_finish(id.as_ptr()) }
}

fn close_writer(id: &CString) {
    ok(unsafe { defra_blob_writer_close(id.as_ptr()) });
}

fn hash_of(bytes: &[u8]) -> String {
    BlobValue::inline(bytes.to_vec()).id().to_cid().to_string()
}

fn gone(id: &CString) -> String {
    format!("invalid blob writer ID. WriterID: {}", id.to_str().unwrap())
}

#[test]
#[mantra_macros::req_test("defra.blob.writer")]
fn ten_bytes_in_three_chunks_name_one_value() {
    let node = recordings();
    let id = open(node);
    for chunk in [&b"012"[..], b"3456", b"789"] {
        ok(write(&id, chunk));
    }
    assert_eq!(
        ok_json(finish(&id)),
        json!({ "hash": hash_of(b"0123456789"), "size": 10 })
    );
    close(node);
}

#[test]
#[mantra_macros::req_test("defra.blob.writer")]
fn a_written_value_is_named_by_a_create() {
    let node = recordings();
    let value: Vec<u8> = (0..300 * 1024u32).map(|i| (i % 251) as u8).collect();
    let id = open(node);
    for chunk in value.chunks(64 * 1024) {
        ok(write(&id, chunk));
    }
    let written = ok_json(finish(&id));

    let created = query(
        node,
        &format!(
            r#"mutation {{ add_Recording(input: {{title: "t", audio: {{hash: {}, size: {}}}}}) {{ audio {{ bytes }} }} }}"#,
            written["hash"], written["size"]
        ),
    );

    assert!(
        created.to_string().contains(&STANDARD.encode(&value)),
        "the create reads the written bytes back"
    );
    close(node);
}

#[test]
fn a_finished_or_closed_writer_is_gone() {
    let node = recordings();
    let finished = open(node);
    ok(finish(&finished));
    let closed = open(node);
    ok(write(&closed, b"dropped"));
    close_writer(&closed);
    for id in [&finished, &closed] {
        assert_eq!(err(write(id, b"more")), gone(id));
        assert_eq!(err(finish(id)), gone(id));
        close_writer(id);
    }
    close_writer(&cstr("not-an-id"));
    close(node);
}

#[test]
fn closing_a_node_closes_its_writers_only() {
    let (closing, other) = (recordings(), recordings());
    let (gone_with_it, kept) = (open(closing), open(other));

    close(closing);

    assert_eq!(err(write(&gone_with_it, b"late")), gone(&gone_with_it));
    ok(write(&kept, b"here"));
    assert_eq!(ok_json(finish(&kept))["hash"], hash_of(b"here"));
    close(other);
}

#[test]
fn a_writer_opens_only_for_a_blob_outside_a_transaction() {
    let node = recordings();
    assert_eq!(
        err(try_open(node, "title")),
        "field is not a Blob. Field: Recording.title"
    );
    let txn = defra_transaction_create(node, 0).txn_ptr;
    assert_eq!(
        err(try_open(txn, "audio")),
        "not supported: blob writer in a transaction"
    );
    defra_transaction_discard(txn);
    close(node);
}

#[test]
fn null_bytes_are_refused_and_no_bytes_write_nothing() {
    let node = recordings();
    let id = open(node);
    let null = |len| unsafe { defra_blob_writer_write(id.as_ptr(), std::ptr::null(), len) };
    assert_eq!(err(null(3)), "bytes is null");
    ok(null(0));
    assert_eq!(
        ok_json(finish(&id)),
        json!({ "hash": hash_of(b""), "size": 0 })
    );
    close(node);
}
