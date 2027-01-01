//! A `Blob` field reads back as `{hash size bytes}` and writes as base64
//! (`defra.blob.read`, `defra.blob.write`).

use integration_test::actions::{Actions, AddDoc, AddView, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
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

fn hello_answers(request: &str, audio: serde_json::Value) -> Actions {
    Request {
        request: request.into(),
        expected_data: json!({ "Recording": [{ "audio": audio }] }),
        common: Common {
            compare: Some(true),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn hello_recording() -> Actions {
    AddDoc {
        collection: "Recording".into(),
        doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_blobs_members_may_come_through_fragments() {
    case(vec![
        add(recording(None)),
        hello_recording(),
        hello_answers(
            "query { Recording { audio { size ...F } } } fragment F on Blob { hash }",
            json!({ "size": 5, "hash": HELLO }),
        ),
        hello_answers(
            "query { Recording { audio { ...F } } }
             fragment F on Blob { size ...G }
             fragment G on Blob { bytes(offset: 1, length: 2) }",
            json!({ "size": 5, "bytes": "ZWw=" }),
        ),
        hello_answers(
            "query { Recording { audio { ... on Blob { hash } } } }",
            json!({ "hash": HELLO }),
        ),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_blobs_members_answer_under_the_names_they_are_given() {
    case(vec![
        add(recording(None)),
        hello_recording(),
        hello_answers(
            "query { Recording { audio { hash s: size here: local } } }",
            json!({ "hash": HELLO, "s": 5, "here": true }),
        ),
        hello_answers(
            "query { Recording { audio {
                a: bytes(offset: 0, length: 2)
                b: bytes(offset: 2, length: 2)
                bytes
            } } }",
            json!({ "a": "aGU=", "b": "bGw=", "bytes": "aGVsbG8=" }),
        ),
        hello_answers(
            "query { Recording { audio { __typename size } } }",
            json!({ "__typename": "Blob", "size": 5 }),
        ),
        Request {
            request: "query { Recording { audio { a: bytes(offset: 9) } } }".into(),
            expected_data: json!(null),
            expected_error: Some(
                "bytes offset is past the end. Field: Recording.audio, Offset: 9, Size: 5".into(),
            ),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn two_members_of_a_blob_under_one_name_are_refused() {
    let refused = |members: &str, name: &str| -> Actions {
        Request {
            request: format!("query {{ Recording {{ audio {{ {members} }} }} }}").into(),
            expected_error: Some(format!(
                "two members of a Blob are answered under one name. \
                 Field: Recording.audio, Name: {name}"
            )),
            ..Default::default()
        }
        .into()
    };
    case(vec![
        add(recording(None)),
        hello_recording(),
        refused(
            "a: bytes(offset: 0, length: 2) a: bytes(offset: 2, length: 2)",
            "a",
        ),
        refused("bytes(offset: 0, length: 2) bytes", "bytes"),
        refused("size: hash size", "size"),
        refused("a: hash } audio { a: size", "a"),
        refused("size: hash size } _version { cid", "size"),
        // The same member twice is one member.
        hello_answers(
            "query { Recording { audio { s: size s: size hash hash } } }",
            json!({ "s": 5, "hash": HELLO }),
        ),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn slices_past_the_width_limit_are_refused() {
    let slices = |count: usize| -> String {
        let slices: String = (0..count)
            .map(|slice| format!("a{slice}: bytes(offset: 0, length: 2) "))
            .collect();
        format!("query {{ Recording {{ audio {{ {slices} }} }} }}")
    };
    let answers: serde_json::Map<String, serde_json::Value> = (0..100)
        .map(|slice| (format!("a{slice}"), json!("aGU=")))
        .collect();
    case(vec![
        add(recording(None)),
        hello_recording(),
        hello_answers(&slices(100), answers.into()),
        Request {
            request: slices(101).into(),
            expected_error: Some("query exceeds maximum field width of 100 at depth 2".into()),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_view_whose_source_gives_two_members_one_name_is_refused() {
    let mut actions = vec![add(recording(None))];
    for members in [
        "bytes(offset: 0, length: 2) bytes(offset: 2, length: 2)",
        "bytes bytes(offset: 0, length: 2)",
    ] {
        actions.extend(["OnDemand", "Dagless", "Materialized"].map(|mode| {
            AddView {
                query: format!("Recording {{ audio {{ {members} }} }}").into(),
                sdl: format!("type Cut @storage(mode: {mode}) {{ audio: Blob }}").into(),
                expected_error: Some(
                    "two members of a Blob are answered under one name. \
                     Field: Recording.audio, Name: bytes"
                        .into(),
                ),
                ..Default::default()
            }
            .into()
        }));
    }
    case(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_view_that_gives_two_members_of_a_related_blob_one_name_is_refused() {
    case(vec![
        add("type Author { name: String avatar: Blob books: [Book] }\n\
             type Book { title: String author: Author }"
            .into()),
        AddView {
            query: "Book { title author { avatar \
                    { bytes(offset: 0, length: 2) bytes(offset: 2, length: 2) } } }"
                .into(),
            sdl: "type Cut @storage(mode: OnDemand) { title: String author: CutAuthor }\n\
                  interface CutAuthor { avatar: Blob }"
                .into(),
            expected_error: Some(
                "two members of a Blob are answered under one name. \
                 Field: Author.avatar, Name: bytes"
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_view_whose_source_renames_a_member_of_a_blob_is_refused() {
    case(vec![
        add(recording(None)),
        hello_recording(),
        AddView {
            query: "Recording { audio { s: size } }".into(),
            sdl: "type SizeView @storage(mode: OnDemand) { audio: Blob }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { SizeView { audio { size } } }".into(),
            expected_data: json!(null),
            expected_error: Some(
                "the source of a view cannot rename a member of a Blob. \
                 Field: Recording.audio, Alias: s"
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn an_explained_query_keeps_a_related_document_with_the_fields_of_a_blob() {
    case(vec![
        add("type Author { hash: String size: Int books: [Book] }
             type Book { title: String author: Author }"
            .to_owned()),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "hash": "h", "size": 3 })),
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
        Request {
            request: "query @explain(type: execute) { Book { author { hash size } } }".into(),
            expected_data: json!({ "explain": m::nonempty() }),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query @explain(type: predict) { Book { author { hash size } } }".into(),
            expected_data: json!({ "explain": m::nonempty() }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// Only the collection tells a Blob from a related document with fields of these names.
#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_related_document_with_the_fields_of_a_blob_keeps_its_whole_selection() {
    case(vec![
        add("type Author { hash: String size: Int books: [Book] }
             type Book { title: String author: Author }"
            .to_owned()),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "hash": "h", "size": 3 })),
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
        Request {
            request: "query { Book { author { x: hash ...F } } } fragment F on Author { size }"
                .into(),
            expected_data: json!({ "Book": [{ "author": { "x": "h", "size": 3 } }] }),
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
fn related_documents_with_the_fields_of_a_blob_keep_their_arguments() {
    let book = |size: i64| {
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({ "size": size, "author": m::r("author") })),
            ..Default::default()
        }
        .into()
    };
    let answers = |arguments: &str, sizes: &[i64]| {
        let books: Vec<_> = sizes.iter().map(|size| json!({ "size": size })).collect();
        Request {
            request: format!("query {{ Author {{ books({arguments}) {{ size }} }} }}").into(),
            expected_data: json!({ "Author": [{ "books": books }] }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    case(vec![
        add("type Author { name: String books: [Book] }
             type Book { size: Int author: Author }"
            .to_owned()),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "name": "Frank" })),
            common: Common {
                capture: captures([("author", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        book(1),
        book(2),
        book(3),
        answers("order: {size: DESC}, limit: 1", &[3]),
        answers("filter: {size: {_eq: 2}}", &[2]),
    ])
    .execute();
}
