//! A value uploaded in parts over HTTP and named by a write
//! (`defra.blob.upload`, `defra.blob.write.claim`).

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{Actions, AddDoc, BlobUpload, UploadStep};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::support::{add, blob_hash, bytes_of, reads, recording, LARGE};

const HTTP: Option<&[ClientType]> = Some(&[ClientType::RustHttp]);
const HALF: usize = LARGE / 2;

fn acting_as(seed: Option<u64>) -> Common {
    Common {
        identity_seed: seed,
        compare: Some(true),
        ..Default::default()
    }
}

fn part(value: &[u8], first: usize, end: usize) -> UploadStep {
    UploadStep::Part {
        first: first as u64,
        last: end as u64 - 1,
        bytes: STANDARD.encode(&value[first..end]),
    }
}

fn upload(size: usize, seed: Option<u64>, steps: Vec<UploadStep>, answers: Vec<Value>) -> Actions {
    let mut expected = vec![json!({
        "status": 201,
        "body": { "upload": "<id>", "received": 0 },
    })];
    expected.extend(answers);
    BlobUpload {
        collection: "Recording".into(),
        field: "audio".into(),
        size: size as u64,
        steps,
        expected_data: Value::Array(expected),
        common: acting_as(seed),
        ..Default::default()
    }
    .into()
}

fn received(bytes: usize) -> Value {
    json!({ "status": 200, "body": { "upload": "<id>", "received": bytes } })
}

fn progress(bytes: usize, size: usize) -> Value {
    json!({ "status": 200, "body": { "upload": "<id>", "received": bytes, "size": size } })
}

fn committed(value: &[u8]) -> Value {
    json!({ "status": 200, "body": { "hash": blob_hash(value), "size": value.len() } })
}

fn refused(status: u16, error: String) -> Value {
    json!({ "status": status, "body": { "error": error } })
}

/// `seed` uploads `value` as one part and commits it.
fn uploaded(value: &[u8], seed: Option<u64>) -> Actions {
    upload(
        value.len(),
        seed,
        vec![part(value, 0, value.len()), UploadStep::Commit],
        vec![received(value.len()), committed(value)],
    )
}

fn names(value: &[u8]) -> AddDoc {
    AddDoc {
        collection: "Recording".into(),
        doc_map: Some(json!({
            "title": "talk",
            "audio": { "hash": blob_hash(value), "size": value.len() },
        })),
        ..Default::default()
    }
}

fn not_held(value: &[u8], seed: Option<u64>) -> Actions {
    AddDoc {
        expected_error: Some(format!(
            "value not held by this writer. Hash: {}",
            blob_hash(value)
        )),
        common: acting_as(seed),
        ..names(value)
    }
    .into()
}

fn reads_back(value: &[u8]) -> Actions {
    reads(
        "query { Recording { title audio { hash size bytes } } }",
        json!({
            "Recording": [{
                "title": "talk",
                "audio": {
                    "hash": blob_hash(value),
                    "size": value.len(),
                    "bytes": STANDARD.encode(value),
                },
            }]
        }),
    )
    .into()
}

fn over_http(actions: Vec<Actions>) {
    TestCase {
        client_types: HTTP,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.parts")]
fn a_value_uploaded_in_parts_is_named_by_a_write_and_reads_back() {
    let value = bytes_of(LARGE);
    over_http(vec![
        add(recording(None)),
        upload(
            LARGE,
            None,
            vec![
                part(&value, 0, HALF),
                part(&value, HALF, LARGE),
                UploadStep::Commit,
            ],
            vec![received(HALF), received(LARGE), committed(&value)],
        ),
        names(&value).into(),
        reads_back(&value),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.parts")]
fn a_part_past_the_size_and_an_early_commit_are_refused() {
    let value = bytes_of(LARGE);
    let past = UploadStep::Part {
        first: LARGE as u64,
        last: LARGE as u64 + 9,
        bytes: STANDARD.encode([0u8; 10]),
    };
    over_http(vec![
        add(recording(None)),
        upload(
            LARGE,
            None,
            vec![
                part(&value, 0, HALF),
                UploadStep::Commit,
                part(&value, HALF, LARGE),
                past,
                UploadStep::Progress {
                    identity_seed: None,
                },
            ],
            vec![
                received(HALF),
                refused(
                    400,
                    format!("upload is not complete. Upload: <id>, Received: {HALF}, Size: {LARGE}"),
                ),
                received(LARGE),
                refused(
                    400,
                    format!(
                        "upload is over its declared size. Upload: <id>, Received: {LARGE}, Size: {LARGE}"
                    ),
                ),
                progress(LARGE, LARGE),
            ],
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.resume")]
fn an_upload_goes_on_from_the_byte_it_reached_and_commits_once() {
    let value = bytes_of(LARGE);
    over_http(vec![
        add(recording(None)),
        upload(
            LARGE,
            None,
            vec![
                part(&value, 0, HALF),
                UploadStep::Progress {
                    identity_seed: None,
                },
                part(&value, 0, HALF),
                part(&value, HALF, LARGE),
                UploadStep::Commit,
                UploadStep::Commit,
            ],
            vec![
                received(HALF),
                progress(HALF, LARGE),
                refused(
                    409,
                    format!(
                        "part does not start where the upload is. Upload: <id>, Received: {HALF}, Start: 0"
                    ),
                ),
                received(LARGE),
                committed(&value),
                refused(409, "upload already committed. Upload: <id>".to_owned()),
            ],
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.resume")]
fn another_identity_does_not_see_an_upload() {
    let value = bytes_of(LARGE);
    over_http(vec![
        add(recording(None)),
        upload(
            LARGE,
            Some(1),
            vec![
                part(&value, 0, HALF),
                UploadStep::Progress {
                    identity_seed: Some(2),
                },
                UploadStep::Progress {
                    identity_seed: Some(1),
                },
            ],
            vec![
                received(HALF),
                refused(404, "upload not found: <id>".to_owned()),
                progress(HALF, LARGE),
            ],
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.abort")]
fn an_aborted_upload_is_gone() {
    let value = bytes_of(LARGE);
    over_http(vec![
        add(recording(None)),
        upload(
            LARGE,
            None,
            vec![
                part(&value, 0, HALF),
                UploadStep::Abort,
                UploadStep::Progress {
                    identity_seed: None,
                },
            ],
            vec![
                received(HALF),
                json!({ "status": 204, "body": null }),
                refused(404, "upload not found: <id>".to_owned()),
            ],
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.write.claim")]
fn a_write_naming_a_value_nobody_uploaded_is_refused() {
    TestCase::from_actions(vec![
        add(recording(None)),
        not_held(&bytes_of(LARGE), None),
        reads("query { Recording { title } }", json!({ "Recording": [] })).into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.write.claim")]
fn a_value_another_identity_uploaded_is_refused_until_it_is_uploaded_again() {
    let value = bytes_of(LARGE);
    over_http(vec![
        add(recording(None)),
        uploaded(&value, Some(1)),
        not_held(&value, Some(2)),
        uploaded(&value, Some(2)),
        AddDoc {
            common: acting_as(Some(2)),
            ..names(&value)
        }
        .into(),
        reads_back(&value),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.write.claim")]
fn a_short_uploaded_value_reads_back() {
    let value = bytes_of(10);
    over_http(vec![
        add(recording(None)),
        uploaded(&value, None),
        names(&value).into(),
        reads_back(&value),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.write.claim")]
fn an_uploaded_value_is_encrypted_by_the_write_that_names_it() {
    let value = bytes_of(LARGE);
    over_http(vec![
        add(recording(None)),
        uploaded(&value, None),
        AddDoc {
            is_doc_encrypted: Some(true),
            encrypted_fields: Some(vec![]),
            ..names(&value)
        }
        .into(),
        reads_back(&value),
    ]);
}
