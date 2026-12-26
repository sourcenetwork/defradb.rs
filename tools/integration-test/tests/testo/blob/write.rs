//! A Blob field is written as base64, and an update that names another value
//! is a normal field update (`defra.blob.write`, `defra.blob.write.update`).

use integration_test::actions::{AddDoc, Request, UpdateDoc};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::support::{add, recording};

/// The BLAKE3 CIDv1 of the five bytes `hello`.
const HELLO: &str = "bafkr4ihkr4ld3m4gqkjf4reryxsy2s5tkbxprqkow6fin2iiyvreuzzab4";

/// The BLAKE3 CIDv1 of the five bytes `world`.
const WORLD: &str = "bafkr4igxrffos4lnhdjn7lioyvkcjsrsd3qsiu6vd4ntvxvxpuchl3myrq";

/// The identity `{hash size bytes}` of the five bytes `hello`.
fn hello_blob() -> serde_json::Value {
    json!({ "hash": HELLO, "size": 5, "bytes": "aGVsbG8=" })
}

#[test]
#[mantra_macros::req_test("defra.blob.write.base64")]
fn a_create_answers_the_blob_object_the_query_reads_back() {
    // The create's own answer holds the field, not only its `_docID`.
    TestCase::from_actions(vec![
        add(recording(None)),
        Request {
            request: "mutation { add_Recording(input: {title: \"talk\", audio: \"aGVsbG8=\"}) \
                      { audio { hash size bytes } } }"
                .into(),
            expected_data: json!({ "add_Recording": [{ "audio": hello_blob() }] }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { audio { hash size bytes } } }".into(),
            expected_data: json!({ "Recording": [{ "audio": hello_blob() }] }),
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
fn base64_that_does_not_decode_is_refused_and_writes_nothing() {
    TestCase::from_actions(vec![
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
#[mantra_macros::req_test("defra.blob.write.update")]
fn an_update_to_another_value_reads_back_that_value_and_null_leaves_none() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            add(recording(None)).into(),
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
            UpdateDoc {
                collection: "Recording".into(),
                doc_id: Text::reference("doc0_0"),
                doc_map: json!({ "title": "talk", "audio": "d29ybGQ=" }),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Recording { audio { hash size bytes } } }".into(),
                expected_data: json!({ "Recording": [{
                    "audio": { "hash": WORLD, "size": 5, "bytes": "d29ybGQ=" }
                }] }),
                common: Common {
                    compare: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            // Setting the field to null leaves no value.
            UpdateDoc {
                collection: "Recording".into(),
                doc_id: Text::reference("doc0_0"),
                doc_map: json!({ "audio": null }),
                expected_data: json!({}),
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
        ],
        ..Default::default()
    }
    .execute();
}
