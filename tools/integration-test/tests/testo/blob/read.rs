//! A Blob field reads back as `{hash size bytes}`, whole or sliced
//! (`defra.blob.read`, `defra.blob.read.bytes`, `defra.blob.read.cap`).

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{AddDoc, AddView, RefreshViews, Request, UpdateDoc};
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
                sdl: "type RecordingView @materialized(if: true) { audio: Blob }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Recording".into(),
                doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
                common: Common {
                    capture: captures([("doc0_0", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            refreshes(None),
            UpdateDoc {
                collection: "Recording".into(),
                doc_id: Text::reference("doc0_0"),
                doc_map: json!({ "audio": over }),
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
