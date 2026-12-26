//! A `Blob` field reads back as `{hash size bytes}` and writes as base64
//! (`defra.blob.read`, `defra.blob.write`).

use integration_test::actions::{Actions, AddDoc, Request};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::support::{add, recording};

/// Go's Blob is a hex string, so these shapes and refusals are Rust's alone.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// The BLAKE3 CIDv1 of the five bytes `hello`.
const HELLO: &str = "bafkr4ihkr4ld3m4gqkjf4reryxsy2s5tkbxprqkow6fin2iiyvreuzzab4";

/// The BLAKE3 CIDv1 of no bytes.
const EMPTY: &str = "bafkr4ifpcne3t5pzugtkaqcn5i3nzskjtpfslsnnyejlpte2spfoihzsmi";

fn case(actions: Vec<Actions>) -> TestCase {
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_blob_field_reads_back_as_its_hash_size_and_bytes() {
    case(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { audio { hash size bytes } } }".into(),
            expected_data: json!({
                "Recording": [{
                    "audio": { "hash": HELLO, "size": 5, "bytes": "aGVsbG8=" }
                }]
            }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_null_blob_reads_back_as_null() {
    case(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": null })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { audio { hash size bytes } } }".into(),
            expected_data: json!({ "Recording": [{ "audio": null }] }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_blob_field_selected_without_its_members_is_refused() {
    case(vec![
        add(recording(None)),
        Request {
            request: "query { Recording { audio } }".into(),
            expected_error: Some(
                "Field \"audio\" of type \"Blob\" must have a selection of subfields. \
                 Did you mean \"audio { ... }\"?"
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read.slice")]
fn bytes_reads_only_the_slice_it_names() {
    // `hello` from byte 1: `ell`.
    case(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { audio { bytes(offset: 1, length: 3) } } }".into(),
            expected_data: json!({ "Recording": [{ "audio": { "bytes": "ZWxs" } }] }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read.slice")]
fn a_slice_whose_length_passes_the_end_is_served_to_the_end() {
    case(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { audio { bytes(offset: 3, length: 100) } } }".into(),
            expected_data: json!({ "Recording": [{ "audio": { "bytes": "bG8=" } }] }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read.slice")]
fn an_offset_past_the_end_is_refused() {
    case(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { audio { bytes(offset: 5, length: 1) } } }".into(),
            expected_error: Some(
                "bytes offset is past the end. Field: Recording.audio, Offset: 5, Size: 5".into(),
            ),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read.slice")]
fn a_negative_offset_is_refused() {
    case(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { audio { bytes(offset: -1) } } }".into(),
            expected_error: Some(
                "bytes offset must not be negative. Field: Recording.audio, Offset: -1".into(),
            ),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.write.base64")]
fn a_mutation_writes_base64_bytes_and_answers_the_blob_object() {
    case(vec![
        add(recording(None)),
        Request {
            request: "mutation { add_Recording(input: {title: \"talk\", audio: \"aGVsbG8=\"}) \
                      { audio { hash size bytes } } }"
                .into(),
            expected_data: json!({
                "add_Recording": [{
                    "audio": { "hash": HELLO, "size": 5, "bytes": "aGVsbG8=" }
                }]
            }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { audio { hash size bytes } } }".into(),
            expected_data: json!({
                "Recording": [{
                    "audio": { "hash": HELLO, "size": 5, "bytes": "aGVsbG8=" }
                }]
            }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.write.base64")]
fn base64_that_does_not_decode_is_refused() {
    case(vec![
        add(recording(None)),
        Request {
            request: "mutation { add_Recording(input: {title: \"talk\", audio: \"not base64!\"}) \
                      { _docID } }"
                .into(),
            expected_error: Some("invalid base64 in Blob value. Field: Recording.audio".into()),
            ..Default::default()
        }
        .into(),
        // Nothing was written, so no document answers.
        Request {
            request: "query { Recording { title } }".into(),
            expected_data: json!({ "Recording": [] }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.empty")]
fn the_empty_value_has_the_hash_of_no_bytes() {
    case(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "empty", "audio": "" })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        Request {
            // Ordered by title, so the empty value's answer does not depend on
            // which document ID the two writes happened to get.
            request: "query { Recording(order: {title: ASC}) { audio { hash size bytes } } }"
                .into(),
            expected_data: json!({
                "Recording": [
                    { "audio": { "hash": EMPTY, "size": 0, "bytes": "" } },
                    { "audio": { "hash": HELLO, "size": 5, "bytes": "aGVsbG8=" } }
                ]
            }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
