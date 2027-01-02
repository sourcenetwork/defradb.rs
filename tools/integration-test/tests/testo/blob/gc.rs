//! Removing the pieces no kept version names (`defra.piece.gc`). Every value
//! here is 131072 bytes in 32 pieces; with its list it is 33 things.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{
    Actions, AddDoc, BlobGet, BlobUpload, DeleteDoc, PieceGc, PruneHistory, UpdateDoc, UploadStep,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::support::{add, blob_hash, bytes_of};

const HTTP: Option<&[ClientType]> = Some(&[ClientType::RustHttp]);
const SIZE: usize = 128 * 1024;
const SDL: &str = "type Recording @retention(maxDepth: 1) { title: String audio: Blob @pieces(min: 4, avg: 4, max: 4) }";

fn over_http(actions: Vec<Actions>) {
    over_http_with(SDL.into(), actions);
}

fn over_http_with(sdl: String, actions: Vec<Actions>) {
    TestCase {
        client_types: HTTP,
        ..TestCase::from_actions([vec![add(sdl)], actions].concat())
    }
    .execute();
}

/// A value that shares no piece with `bytes_of`.
fn other() -> Vec<u8> {
    bytes_of(SIZE).iter().map(|byte| byte ^ 0xff).collect()
}

fn compared() -> Common {
    Common {
        compare: Some(true),
        ..Default::default()
    }
}

fn sweep(removed: u64) -> Actions {
    PieceGc {
        expected_data: json!({ "removed": removed, "freed": removed > 0 }),
        common: compared(),
        ..Default::default()
    }
    .into()
}

/// Adds a recording and captures its ID under its title.
fn adds(title: &str, audio: Value) -> Actions {
    AddDoc {
        collection: "Recording".into(),
        doc_map: Some(json!({ "title": title, "audio": audio })),
        common: Common {
            capture: captures([(title, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn inline(value: &[u8]) -> Value {
    json!(STANDARD.encode(value))
}

fn replaces(title: &str, value: &[u8]) -> Actions {
    UpdateDoc {
        collection: "Recording".into(),
        doc_id: Text::reference(title),
        doc_map: json!({ "audio": inline(value) }),
        expected_data: json!({}),
        ..Default::default()
    }
    .into()
}

fn prunes(count: usize) -> Actions {
    PruneHistory {
        collection: "Recording".into(),
        expected_count: Some(count),
        ..Default::default()
    }
    .into()
}

fn still_reads(title: &str, value: &[u8]) -> Actions {
    BlobGet {
        collection: "Recording".into(),
        doc_id: Text::reference(title),
        field: "audio".into(),
        expected_data: json!({
            "status": 200,
            "contentLength": value.len().to_string(),
            "bytes": STANDARD.encode(value),
        }),
        common: compared(),
        ..Default::default()
    }
    .into()
}

/// Uploads `value` whole and ends the upload with `last`, answered by `answer`.
fn uploads(value: &[u8], last: UploadStep, answer: Value) -> Actions {
    BlobUpload {
        collection: "Recording".into(),
        field: "audio".into(),
        size: value.len() as u64,
        steps: vec![
            UploadStep::Part {
                first: 0,
                last: value.len() as u64 - 1,
                bytes: STANDARD.encode(value),
            },
            last,
        ],
        expected_data: json!([
            { "status": 201, "body": { "upload": "<id>", "received": 0 } },
            { "status": 200, "body": { "upload": "<id>", "received": value.len() } },
            answer,
        ]),
        common: compared(),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.streaming")]
fn a_sweep_between_the_parts_of_an_upload_removes_none_of_it() {
    let value = bytes_of(SIZE);
    let named = json!({ "hash": blob_hash(&value), "size": SIZE });
    // Two of the 32 pieces.
    let sent = 8192;
    let part = |first: usize, end: usize| UploadStep::Part {
        first: first as u64,
        last: end as u64 - 1,
        bytes: STANDARD.encode(&value[first..end]),
    };
    let received =
        |bytes: usize| json!({ "status": 200, "body": { "upload": "<id>", "received": bytes } });
    let upload = BlobUpload {
        collection: "Recording".into(),
        field: "audio".into(),
        size: SIZE as u64,
        steps: vec![
            part(0, sent),
            UploadStep::Sweep,
            part(sent, SIZE),
            UploadStep::Commit,
        ],
        expected_data: json!([
            { "status": 201, "body": { "upload": "<id>", "received": 0 } },
            received(sent),
            { "status": 200, "body": { "removed": 0, "freed": 0 } },
            received(SIZE),
            { "status": 200, "body": named },
        ]),
        common: compared(),
        ..Default::default()
    };
    over_http(vec![
        upload.into(),
        adds("talk", named),
        BlobGet {
            collection: "Recording".into(),
            doc_id: Text::reference("talk"),
            field: "audio".into(),
            range: Some("bytes=0-131071".into()),
            expected_data: json!({
                "status": 206,
                "contentLength": SIZE.to_string(),
                "contentRange": "bytes 0-131071/131072",
                "bytes": STANDARD.encode(&value),
            }),
            common: compared(),
            ..Default::default()
        }
        .into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.aborted")]
fn an_aborted_uploads_pieces_go_and_a_document_keeps_its_own() {
    let kept = other();
    over_http(vec![
        adds("talk", inline(&kept)),
        uploads(
            &bytes_of(SIZE),
            UploadStep::Abort,
            json!({ "status": 204, "body": null }),
        ),
        sweep(32),
        sweep(0),
        still_reads("talk", &kept),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.replaced")]
fn a_replaced_value_goes_once_no_kept_version_names_it() {
    let new = other();
    over_http(vec![
        adds("talk", inline(&bytes_of(SIZE))),
        replaces("talk", &new),
        sweep(0),
        prunes(1),
        sweep(33),
        still_reads("talk", &new),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.committed")]
fn a_committed_upload_waits_for_the_version_that_names_it() {
    let value = bytes_of(SIZE);
    let named = json!({ "hash": blob_hash(&value), "size": value.len() });
    over_http(vec![
        uploads(
            &value,
            UploadStep::Commit,
            json!({ "status": 200, "body": named }),
        ),
        sweep(0),
        adds("talk", named),
        sweep(0),
        still_reads("talk", &value),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.keeps")]
fn a_value_two_documents_share_stays_while_one_names_it() {
    let shared = bytes_of(SIZE);
    over_http(vec![
        adds("first", inline(&shared)),
        adds("second", inline(&shared)),
        replaces("first", &other()),
        prunes(1),
        sweep(0),
        still_reads("second", &shared),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.dagless")]
fn a_document_without_history_keeps_only_the_value_it_holds() {
    let (first, second) = (bytes_of(SIZE), other());
    over_http_with(
        SDL.replace("@retention(maxDepth: 1)", "@dagless"),
        vec![
            adds("talk", inline(&first)),
            sweep(0),
            still_reads("talk", &first),
            replaces("talk", &second),
            sweep(33),
            still_reads("talk", &second),
            DeleteDoc {
                collection: "Recording".into(),
                doc_id: Text::reference("talk"),
                ..Default::default()
            }
            .into(),
            sweep(33),
        ],
    );
}
