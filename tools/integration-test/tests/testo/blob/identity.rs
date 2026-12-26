//! The same bytes give the same `{hash, size}` everywhere (`defra.blob.identity`).

use integration_test::actions::{Actions, AddDoc, Request};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::support::{add, recording};

/// Go's Blob answers hex, so these shapes are Rust's alone.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// The BLAKE3 CIDv1 of the five bytes `hello`.
const HELLO: &str = "bafkr4ihkr4ld3m4gqkjf4reryxsy2s5tkbxprqkow6fin2iiyvreuzzab4";

/// The BLAKE3 CIDv1 of the five bytes `world`.
const WORLD: &str = "bafkr4igxrffos4lnhdjn7lioyvkcjsrsd3qsiu6vd4ntvxvxpuchl3myrq";

/// A `TestCase` whose Blob shapes only Rust clients answer.
fn case(actions: Vec<Actions>) -> TestCase {
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
}

/// The BLAKE3 CIDv1 of 131072 zero bytes, a value past the inline limit so its
/// field's `@pieces` sizes decide how it is cut.
const LONG: &str = "bafkr4ibtxlosy44nx4ol527te6n7nwqe5zbzsutw66do7dotb63qr4losu";

/// The base64 of 131072 zero bytes: an `A` for every six bits and one pad.
fn long_base64() -> String {
    format!("{}=", "A".repeat(174_763))
}

/// Reads `{hash size}` of `Recording.audio`, which is all the identity claims.
fn reads_identity(text: &str) -> Request {
    Request {
        request: r#"
            query {
                Recording {
                    title
                    audio { hash size }
                }
            }
        "#
        .into(),
        expected_data: json!({
            "Recording": [{ "title": "talk", "audio": { "hash": text, "size": 5 } }]
        }),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.blob.identity.hash")]
fn five_bytes_read_back_as_their_blake3_hash_and_size() {
    case(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        reads_identity(HELLO).into(),
        // Another value has another hash, so the first answer is not one every
        // Blob field gives.
        Request {
            request: r#"
                query {
                    Recording {
                        audio { hash size }
                    }
                }
            "#
            .into(),
            expected_data: json!({ "Recording": [{ "audio": { "hash": HELLO, "size": 5 } }] }),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "other", "audio": "d29ybGQ=" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"
                query {
                    Recording(filter: {title: {_eq: "other"}}) {
                        audio { hash size }
                    }
                }
            "#
            .into(),
            expected_data: json!({ "Recording": [{ "audio": { "hash": WORLD, "size": 5 } }] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.identity")]
fn the_same_bytes_in_two_fields_report_one_pair() {
    // Two collections, so neither can borrow the other's value: the pair comes
    // from the bytes, which are the same.
    case(vec![
        add(recording(None)),
        add("type Album { title: String audio: Blob }".to_owned()),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Album".into(),
            doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"
                query {
                    Recording { audio { hash size } }
                    Album { audio { hash size } }
                }
            "#
            .into(),
            expected_data: json!({
                "Recording": [{ "audio": { "hash": HELLO, "size": 5 } }],
                "Album": [{ "audio": { "hash": HELLO, "size": 5 } }],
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
#[mantra_macros::req_test("defra.blob.identity.stored")]
fn a_cut_value_reports_one_pair_however_it_was_cut() {
    // The two fields cut the same 131072 bytes at different sizes: one at the
    // defaults, one at four KiB. The stored pieces differ, the pair and the
    // bytes answered do not.
    let value = long_base64();
    let audio = json!({ "hash": LONG, "size": 131_072, "bytes": value });
    case(vec![
        add(recording(None)),
        add("type Track { title: String audio: Blob @pieces(min: 4, avg: 4, max: 4) }".to_owned()),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": value })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Track".into(),
            doc_map: Some(json!({ "title": "talk", "audio": value })),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"
                    query {
                        Recording { audio { hash size bytes } }
                        Track { audio { hash size bytes } }
                    }
                "#
            .into(),
            expected_data: json!({
                "Recording": [{ "audio": audio }],
                "Track": [{ "audio": audio }],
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
