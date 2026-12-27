use std::ffi::CString;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use defra_core::BlobValue;

use super::*;
use crate::test_support::{add_collection, close, cstr, err, node, ok, ok_json, query};
use crate::txn::{defra_transaction_create, defra_transaction_discard};

const SDL: &str = "type Recording { title: String audio: Blob }";

fn value(len: u32) -> Vec<u8> {
    (0..len).map(|i| (i * 7 % 251) as u8).collect()
}

/// A node with one recording of `audio`, and the recording's ID.
fn recording(audio: &[u8]) -> (usize, String) {
    let node = node();
    add_collection(node, SDL);
    let created = query(
        node,
        &format!(
            r#"mutation {{ add_Recording(input: {{title: "t", audio: "{}"}}) {{ _docID }} }}"#,
            STANDARD.encode(audio)
        ),
    );
    let text = created.to_string();
    let start = text.find("bae-").expect("a document ID");
    let id = text[start..]
        .split('"')
        .next()
        .unwrap()
        .trim_end_matches('\\');
    (node, id.to_owned())
}

fn try_open(target: usize, doc_id: &str, field: &str, read_ahead: i32) -> DefraResult {
    let (collection, doc_id, field) = (cstr("Recording"), cstr(doc_id), cstr(field));
    let opts = DefraBlobReaderOptions {
        version: std::ptr::null(),
        identity: 0,
        read_ahead,
        _reserved0: 0,
    };
    unsafe {
        defra_blob_reader_open(
            target,
            collection.as_ptr(),
            doc_id.as_ptr(),
            field.as_ptr(),
            &opts,
        )
    }
}

fn open(node: usize, doc_id: &str) -> CString {
    cstr(
        ok_json(try_open(node, doc_id, "audio", 0))["id"]
            .as_str()
            .unwrap(),
    )
}

fn read(id: &CString, len: usize) -> Vec<u8> {
    let mut buffer = vec![0u8; len];
    let count = ok(unsafe { defra_blob_reader_read(id.as_ptr(), buffer.as_mut_ptr(), len) });
    buffer.truncate(count.parse().unwrap());
    buffer
}

fn try_read(id: &CString) -> DefraResult {
    let mut buffer = [0u8; 8];
    unsafe { defra_blob_reader_read(id.as_ptr(), buffer.as_mut_ptr(), buffer.len()) }
}

fn seek(id: &CString, position: u64) -> DefraResult {
    unsafe { defra_blob_reader_seek(id.as_ptr(), position) }
}

fn close_reader(id: &CString) {
    ok(unsafe { defra_blob_reader_close(id.as_ptr()) });
}

fn gone(id: &CString) -> String {
    format!("invalid blob reader ID. ReaderID: {}", id.to_str().unwrap())
}

#[test]
#[mantra_macros::req_test("defra.blob.range.reader")]
fn a_value_reads_to_its_end_and_from_a_seek() {
    for audio in [value(300 * 1024), value(10)] {
        let (node, doc_id) = recording(&audio);
        let opened = ok_json(try_open(node, &doc_id, "audio", -1));
        assert_eq!(opened["size"], audio.len());
        let hash = BlobValue::inline(audio.clone()).id().to_cid().to_string();
        assert_eq!(opened["hash"], hash);
        let id = cstr(opened["id"].as_str().unwrap());

        let mut whole = Vec::new();
        loop {
            let next = read(&id, 70_000);
            if next.is_empty() {
                break;
            }
            whole.extend(next);
        }
        assert!(whole == audio);

        ok(seek(&id, 4));
        assert!(read(&id, 3) == audio[4..7]);
        assert!(read(&id, 3) == audio[7..10]);
        ok(seek(&id, audio.len() as u64 + 9));
        assert!(read(&id, 3).is_empty());
        close_reader(&id);
        close(node);
    }
}

#[test]
fn a_closed_reader_is_gone_and_closing_a_node_closes_its_readers_only() {
    let audio = value(100);
    let ((closing, doc_id), (other, other_id)) = (recording(&audio), recording(&audio));
    let closed = open(closing, &doc_id);
    close_reader(&closed);
    assert_eq!(err(try_read(&closed)), gone(&closed));
    assert_eq!(err(seek(&closed, 0)), gone(&closed));
    close_reader(&closed);
    close_reader(&cstr("not-an-id"));
    let (gone_with_it, kept) = (open(closing, &doc_id), open(other, &other_id));

    close(closing);

    assert_eq!(err(try_read(&gone_with_it)), gone(&gone_with_it));
    assert!(read(&kept, 100) == audio);
    close(other);
}

#[test]
fn a_reader_opens_only_on_a_blob_outside_a_transaction() {
    let (node, doc_id) = recording(&value(10));
    assert_eq!(
        err(try_open(node, &doc_id, "title", 0)),
        "invalid input: field is not a Blob. Field: Recording.title"
    );
    assert_eq!(
        err(try_open(node, &doc_id, "audio", -2)),
        "read_ahead must be -1 or more, got -2"
    );
    let txn = defra_transaction_create(node, 0).txn_ptr;
    assert_eq!(
        err(try_open(txn, &doc_id, "audio", 0)),
        "not supported: blob reader in a transaction"
    );
    defra_transaction_discard(txn);
    close(node);
}

#[test]
fn a_null_buffer_is_refused_and_no_bytes_read_nothing() {
    let (node, doc_id) = recording(&value(10));
    let id = open(node, &doc_id);
    let null = |len| unsafe { defra_blob_reader_read(id.as_ptr(), std::ptr::null_mut(), len) };
    assert_eq!(err(null(3)), "buffer is null");
    assert_eq!(ok(null(0)), "0");
    assert!(read(&id, 10) == value(10));
    close(node);
}
