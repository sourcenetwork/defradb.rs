//! A Blob field read at an older commit answers what was selected, as a read of
//! the current document does (`defra.blob.read.version`).

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{Actions, AddCollection, AddDoc, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::support::{add, recording};

/// Go reads a Blob back as a hex scalar.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn on_rust(actions: Vec<Actions>) {
    TestCase {
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn stores(collection: &str, document: Value, name: &str) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(document),
        common: Common {
            capture: captures([(name, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn updates(collection: &str, name: &str, document: Value) -> Actions {
    UpdateDoc {
        collection: collection.into(),
        doc_id: Text::reference(name),
        doc_map: document,
        expected_data: json!({}),
        ..Default::default()
    }
    .into()
}

/// Captures the newest commit of the document captured as `name`, as `cid`.
fn captures_commit(collection: &str, name: &str) -> Actions {
    Request {
        request: Text::concat([
            Text::from(format!("query {{ {collection}(docID: \"")),
            Text::reference(name),
            Text::from("\") { _version { cid } } }"),
        ]),
        common: Common {
            capture: captures([("cid", &format!("/data/{collection}/0/_version/0/cid"))]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn at_commit(collection: &str, selection: &str) -> Request {
    Request {
        request: Text::concat([
            Text::from(format!("query {{ {collection}(cid: \"")),
            Text::reference("cid"),
            Text::from(format!("\") {{ {selection} }} }}")),
        ]),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.blob.read.version")]
fn an_older_commit_answers_only_what_was_selected() {
    on_rust(vec![
        add(recording(None)),
        stores(
            "Recording",
            json!({ "title": "talk", "audio": "aGVsbG8=" }),
            "doc",
        ),
        captures_commit("Recording", "doc"),
        updates("Recording", "doc", json!({ "audio": "d29ybGQh" })),
        Request {
            expected_data: json!({ "Recording": [{ "audio": { "size": 5 } }] }),
            ..at_commit("Recording", "audio { size }")
        }
        .into(),
        Request {
            expected_data: json!({
                "Recording": [{ "audio": { "hash": m::cid(), "bytes": "aGVsbG8=" } }]
            }),
            ..at_commit("Recording", "audio { hash bytes }")
        }
        .into(),
        Request {
            expected_data: json!({ "Recording": [{ "sound": { "bytes": "ZWw=" } }] }),
            ..at_commit("Recording", "sound: audio { bytes(offset: 1, length: 2) }")
        }
        .into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.read.version")]
fn an_older_commit_keeps_the_cap_on_bytes() {
    let value = vec![7u8; 1_048_577];
    on_rust(vec![
        add(recording(None)),
        stores(
            "Recording",
            json!({ "title": "big", "audio": STANDARD.encode(&value) }),
            "doc",
        ),
        captures_commit("Recording", "doc"),
        Request {
            expected_error: Some(
                "bytes response size exceeds the cap. Field: Recording.audio, Size: 1048577, Cap: 1048576"
                    .into(),
            ),
            ..at_commit("Recording", "audio { bytes }")
        }
        .into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.read.version")]
fn a_related_document_at_an_older_commit_answers_its_blob() {
    on_rust(vec![
        AddCollection {
            sdl: "
                type Track { title: String album: Album }
                type Album { cover: Blob tracks: [Track] }
            "
            .into(),
            ..Default::default()
        }
        .into(),
        stores("Album", json!({ "cover": "aGVsbG8=" }), "album"),
        stores(
            "Track",
            json!({ "title": "one", "_albumID": m::r("album") }),
            "track",
        ),
        captures_commit("Track", "track"),
        updates("Album", "album", json!({ "cover": "d29ybGQh" })),
        Request {
            expected_data: json!({
                "Track": [{ "title": "one", "album": { "cover": { "size": 5, "bytes": "aGVsbG8=" } } }]
            }),
            ..at_commit("Track", "title album { cover { size bytes } }")
        }
        .into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.read.version")]
fn an_older_commit_reads_the_pieces_of_its_own_value() {
    let value: Vec<u8> = (0..200 * 1024u32).map(|i| (i % 251) as u8).collect();
    on_rust(vec![
        add(recording(None)),
        stores(
            "Recording",
            json!({ "title": "talk", "audio": STANDARD.encode(&value) }),
            "doc",
        ),
        captures_commit("Recording", "doc"),
        updates("Recording", "doc", json!({ "audio": "d29ybGQh" })),
        Request {
            expected_data: json!({
                "Recording": [{
                    "audio": { "size": value.len(), "bytes": STANDARD.encode(&value) },
                    "part": { "bytes": STANDARD.encode(&value[100_000..101_024]) },
                }]
            }),
            ..at_commit(
                "Recording",
                "audio { size bytes } part: audio { bytes(offset: 100000, length: 1024) }",
            )
        }
        .into(),
    ]);
}
