//! A Blob field reads back as `{hash size bytes}`, whole or sliced
//! (`defra.blob.read`, `defra.blob.read.bytes`, `defra.blob.read.cap`).

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{
    AddCollection, AddDoc, AddView, Close, HttpAuth, NewNode, RefreshViews, Request, Restart, Start,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::support::{add, recording};

/// The node's default cap on the value bytes one `bytes` answer carries.
const CAP: usize = 1_048_576;

#[test]
#[mantra_macros::req_test("defra.blob.read.bytes")]
fn bytes_alone_is_the_whole_value_in_padded_base64() {
    TestCase::from_actions(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "empty", "audio": "" })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "none", "audio": null })),
            ..Default::default()
        }
        .into(),
        // Ordered by `title`, so each answer names its document.
        Request {
            request: "query { Recording(order: {title: ASC}) { title audio { bytes } } }".into(),
            expected_data: json!({
                "Recording": [
                    { "title": "empty", "audio": { "bytes": "" } },
                    { "title": "none", "audio": null },
                    { "title": "talk", "audio": { "bytes": "aGVsbG8=" } },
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

#[test]
#[mantra_macros::req_test("defra.blob.read.bytes")]
fn a_long_value_reads_back_as_its_whole_base64_with_no_line_breaks() {
    // 307200 bytes answer a 409600-character `bytes` string whose decoded bytes
    // are the value written.
    let value: Vec<u8> = (0..307_200u32).map(|i| (i % 251) as u8).collect();
    let encoded = STANDARD.encode(&value);
    TestCase::from_actions(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "long", "audio": encoded })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { audio { hash size bytes } } }".into(),
            expected_data: json!({
                "Recording": [{
                    "audio": { "hash": m::cid(), "size": 307_200, "bytes": encoded }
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
#[mantra_macros::req_test("defra.blob.read.cap")]
fn a_value_over_the_cap_is_refused_and_hash_and_size_still_answer() {
    // One byte over the cap: `bytes` alone is refused, `hash` and `size` are
    // not capped and answer in the same request.
    let value: Vec<u8> = (0..=CAP).map(|i| (i % 251) as u8).collect();
    let encoded = STANDARD.encode(&value);
    TestCase::from_actions(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "big", "audio": encoded })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { audio { bytes } } }".into(),
            expected_error: Some(format!(
                "bytes response size exceeds the cap. Field: Recording.audio, Size: {}, Cap: {CAP}; read it with bytes(offset:, length:)",
                CAP + 1
            )),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { audio { hash size } } }".into(),
            expected_data: json!({
                "Recording": [{ "audio": { "hash": m::cid(), "size": CAP + 1 } }]
            }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // A slice under the cap is served from the over-cap value.
        Request {
            request: "query { Recording { audio { bytes(offset: 1048576, length: 1) } } }".into(),
            expected_data: json!({
                "Recording": [{
                    "audio": { "bytes": STANDARD.encode(&value[CAP..]) }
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

/// Go's Blob has no members to name.
#[test]
#[mantra_macros::req_test("defra.blob.view")]
fn a_view_that_names_a_blob_without_its_members_is_refused() {
    let refused = |query: &str, sdl: &str, field: &str| {
        AddView {
            query: query.into(),
            sdl: sdl.into(),
            expected_error: Some(format!(
                "Field \"{field}\" of type \"Blob\" must have a selection of subfields"
            )),
            ..Default::default()
        }
        .into()
    };
    TestCase {
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Author { name: String avatar: Blob books: [Book] }\n\
                      type Book { title: String author: Author }"
                    .into(),
                ..Default::default()
            }
            .into(),
            refused(
                "Author { name avatar }",
                "type AuthorView @storage(mode: OnDemand) { name: String avatar: Blob }",
                "avatar",
            ),
            refused(
                "Book { title author { avatar } }",
                "type BookView @storage(mode: Dagless) { title: String author: BookAuthor }\n\
                 interface BookAuthor { avatar: Blob }",
                "avatar",
            ),
            // Neither refusal left a view behind.
            AddView {
                query: "Author { name avatar { hash size bytes } }".into(),
                sdl: "type AuthorView @storage(mode: OnDemand) { name: String avatar: Blob }"
                    .into(),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// Go's Blob has no members, so it has no such view.
#[test]
#[mantra_macros::req_test("defra.blob.read.cap")]
fn a_view_refresh_over_the_cap_fails_and_keeps_its_rows() {
    let over = STANDARD.encode(vec![7u8; CAP + 1]);
    let refreshes = |expected_error: Option<String>| {
        RefreshViews {
            expected_error,
            ..Default::default()
        }
        .into()
    };
    TestCase {
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(vec![
            add(recording(None)),
            AddView {
                query: "Recording { audio { hash size bytes } }".into(),
                sdl: "type RecordingView @storage(mode: Dagless) { audio: Blob }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Recording".into(),
                doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
                ..Default::default()
            }
            .into(),
            refreshes(None),
            AddDoc {
                collection: "Recording".into(),
                doc_map: Some(json!({ "title": "big", "audio": over })),
                ..Default::default()
            }
            .into(),
            refreshes(Some("bytes response size exceeds the cap".into())),
            Request {
                request: "query { RecordingView { audio { bytes } } }".into(),
                expected_data: json!({
                    "RecordingView": [{ "audio": { "bytes": "aGVsbG8=" } }]
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read.slice")]
fn a_views_slice_is_read_once_and_past_the_end_is_refused() {
    const PAST_THE_END: &str =
        "bytes offset is past the end. Field: Recording.audio, Offset: 1, Size: 1";
    let refreshes = |expected_error: Option<String>| {
        RefreshViews {
            expected_error,
            ..Default::default()
        }
        .into()
    };
    TestCase {
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(vec![
            NewNode {
                database_dir: Some(String::new()),
                ..Default::default()
            }
            .into(),
            add(recording(None)),
            AddView {
                query: "Recording { audio { bytes(offset: 1, length: 2) } }".into(),
                sdl: "type PartView @storage(mode: Dagless) { audio: Blob }".into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Recording { audio { bytes(offset: 1, length: 2) } }".into(),
                sdl: "type LivePartView @storage(mode: OnDemand) { audio: Blob }".into(),
                ..Default::default()
            }
            .into(),
            Restart::default().into(),
            AddDoc {
                collection: "Recording".into(),
                doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
                ..Default::default()
            }
            .into(),
            refreshes(None),
            Request {
                request: "query { PartView { audio { bytes } } }".into(),
                expected_data: json!({
                    "PartView": [{ "audio": { "bytes": "ZWw=" } }]
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { LivePartView { audio { bytes } } }".into(),
                expected_data: json!({
                    "LivePartView": [{ "audio": { "bytes": "ZWw=" } }]
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { PartView { audio { bytes(offset: 1) } } }".into(),
                expected_data: json!({
                    "PartView": [{ "audio": { "bytes": "bA==" } }]
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { LivePartView { audio { bytes(offset: 1) } } }".into(),
                expected_data: json!({
                    "LivePartView": [{ "audio": { "bytes": "bA==" } }]
                }),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Recording".into(),
                doc_map: Some(json!({ "title": "tiny", "audio": "aA==" })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { LivePartView { audio { bytes } } }".into(),
                expected_error: Some(PAST_THE_END.into()),
                ..Default::default()
            }
            .into(),
            refreshes(Some(PAST_THE_END.into())),
            Request {
                request: "query { PartView { audio { bytes } } }".into(),
                expected_data: json!({
                    "PartView": [{ "audio": { "bytes": "ZWw=" } }]
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_view_reads_the_blob_of_a_related_document() {
    const SLICE: &str = "bytes(offset: 1, length: 2)";
    let sdl = |name: &str, mode: &str| {
        format!(
            "type {name} @storage(mode: {mode}) {{ title: String author: {name}Author }}\n\
             interface {name}Author {{ name: String avatar: Blob }}"
        )
    };
    let source = "Book { title author { name avatar { hash size bytes } } }";
    let read = |name: &str| {
        Request {
            request: format!(
                "query {{ {name} {{ title author {{ name avatar {{ hash size bytes }} }} }} }}"
            )
            .into(),
            expected_data: json!({
                name: [{
                    "title": "Dune",
                    "author": {
                        "name": "Frank",
                        "avatar": { "hash": m::cid(), "size": 5, "bytes": "aGVsbG8=" }
                    }
                }]
            }),
            ..Default::default()
        }
        .into()
    };
    let read_slice = |name: &str| {
        Request {
            request: format!("query {{ {name} {{ author {{ avatar {{ size {SLICE} }} }} }} }}")
                .into(),
            expected_data: json!({
                name: [{ "author": { "avatar": { "size": 5, "bytes": "ZWw=" } } }]
            }),
            ..Default::default()
        }
        .into()
    };
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Author { name: String avatar: Blob books: [Book] }\n\
                  type Book { title: String author: Author }"
                .into(),
            ..Default::default()
        }
        .into(),
        AddView {
            query: source.into(),
            sdl: sdl("BookView", "Dagless").into(),
            ..Default::default()
        }
        .into(),
        AddView {
            query: source.into(),
            sdl: sdl("LiveBookView", "OnDemand").into(),
            ..Default::default()
        }
        .into(),
        AddView {
            query: source.into(),
            sdl: sdl("StoredBookView", "Materialized").into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "name": "Frank", "avatar": "aGVsbG8=" })),
            common: Common {
                capture: captures([("author", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({ "title": "Dune", "author": m::r("author") })),
            ..Default::default()
        }
        .into(),
        RefreshViews::default().into(),
        read("BookView"),
        read("LiveBookView"),
        read("StoredBookView"),
        read_slice("BookView"),
        read_slice("LiveBookView"),
        read_slice("StoredBookView"),
    ])
    .execute();
}

/// The clients that send a signed bearer token over HTTP.
const TOKEN_CLIENTS: &[ClientType] = &[ClientType::RustHttp, ClientType::Cli, ClientType::GoHttp];

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_whole_document_read_leaves_out_bytes_over_the_cap() {
    let over = STANDARD.encode(vec![7u8; CAP + 1]);
    let read = |doc: &str, expected: serde_json::Value| {
        HttpAuth {
            get: Some(Text::concat([
                Text::from("/api/v0/collections/Recording/document/"),
                Text::reference(doc),
            ])),
            expected_data: json!({ "status": 200, "body": m::object(expected) }),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    TestCase {
        client_types: Some(TOKEN_CLIENTS),
        ..TestCase::from_actions(vec![
            Close {
                keep_data: true,
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: true,
                node_identity_seed: Some(0),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: recording(None).into(),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Recording".into(),
                doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Recording".into(),
                doc_map: Some(json!({ "title": "big", "audio": over })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("big", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            read(
                "doc",
                json!({
                    "title": "talk",
                    "audio": { "hash": m::cid(), "size": 5, "bytes": "aGVsbG8=" }
                }),
            ),
            read(
                "big",
                json!({
                    "title": "big",
                    "audio": { "hash": m::cid(), "size": CAP + 1 }
                }),
            ),
        ])
    }
    .execute();
}
