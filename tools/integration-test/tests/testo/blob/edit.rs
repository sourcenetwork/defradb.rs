//! A part of a value changed over HTTP and named by a write (`defra.blob.upload.edit`).

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, BlobEdit, BlobGet, Request, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::support::{add, blob_hash, bytes_of, recording, LARGE};

const HTTP: Option<&[ClientType]> = Some(&[ClientType::RustHttp]);

const POLICY: &str = "
description: a policy whose documents only their owner and their readers read
name: test
resources:
- name: recordings
  permissions:
  - name: delete
  - expr: reader
    name: read
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
";

fn over_http(actions: Vec<Actions>) {
    TestCase {
        client_types: HTTP,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn acting_as(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// Adds a recording and captures its ID as `doc`.
fn stores(document: Value, common: Common) -> Actions {
    AddDoc {
        collection: "Recording".into(),
        doc_map: Some(document),
        common: Common {
            capture: captures([("doc", "/docID")]),
            ..common
        },
        ..Default::default()
    }
    .into()
}

fn stored(value: &[u8]) -> Vec<Actions> {
    vec![
        add(recording(None)),
        stores(
            json!({ "title": "talk", "audio": STANDARD.encode(value) }),
            Common::default(),
        ),
    ]
}

/// Reads `audio` of the document captured as `doc`.
fn get(range: Option<&str>, expected: Value) -> BlobGet {
    BlobGet {
        collection: "Recording".into(),
        doc_id: Text::reference("doc"),
        field: "audio".into(),
        range: range.map(str::to_owned),
        expected_data: expected,
        ..Default::default()
    }
}

fn whole(value: &[u8]) -> Value {
    json!({
        "status": 200,
        "contentLength": value.len().to_string(),
        "bytes": STANDARD.encode(value),
    })
}

/// Puts `new` in the place of bytes `at..resume` of the document captured as `doc`.
fn edit(at: usize, resume: usize, new: &[u8], expected: Value) -> BlobEdit {
    BlobEdit {
        collection: "Recording".into(),
        doc_id: Text::reference("doc"),
        field: "audio".into(),
        at: Some(at as u64),
        resume: Some(resume as u64),
        bytes: STANDARD.encode(new),
        expected_data: expected,
        ..Default::default()
    }
}

fn answers(value: &[u8]) -> Value {
    json!({ "status": 200, "body": { "hash": blob_hash(value), "size": value.len() } })
}

fn refused(status: u16, error: impl Into<Value>) -> Value {
    m::object(json!({ "status": status, "body": { "error": error.into() } }))
}

/// Names `value` as the document's `audio`.
fn named(value: &[u8]) -> Actions {
    UpdateDoc {
        collection: "Recording".into(),
        doc_id: Text::reference("doc"),
        doc_map: json!({ "audio": { "hash": blob_hash(value), "size": value.len() } }),
        expected_data: json!({}),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.edit")]
fn a_part_of_a_value_is_replaced_and_the_new_value_reads_back() {
    let value = bytes_of(LARGE);
    let new = vec![0xff; 100];
    let expected = [&value[..100_000], &new[..], &value[100_100..]].concat();
    let mut actions = stored(&value);
    actions.extend([
        edit(100_000, 100_100, &new, answers(&expected)).into(),
        get(None, whole(&value)).into(),
        named(&expected),
        get(None, whole(&expected)).into(),
        edit(1000, LARGE, &[], answers(&expected[..1000])).into(),
        edit(
            LARGE,
            LARGE,
            &new,
            answers(&[&expected[..], &new[..]].concat()),
        )
        .into(),
    ]);
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.edit")]
fn an_edit_names_the_version_it_starts_from() {
    let first = bytes_of(LARGE);
    let second: Vec<u8> = first.iter().map(|byte| byte ^ 0xff).collect();
    let mut actions = stored(&first);
    actions.extend([
        Request {
            request: Text::concat([
                Text::from("query { _commits(docID: \""),
                Text::reference("doc"),
                Text::from("\", filter: {fieldName: {_eq: \"_C\"}}) { cid } }"),
            ]),
            common: Common {
                capture: captures([("first", "/data/_commits/0/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Recording".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({ "audio": STANDARD.encode(&second) }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
        BlobEdit {
            version: Some(Text::reference("first")),
            ..edit(
                10,
                20,
                b"new",
                answers(&[&first[..10], &b"new"[..], &first[20..]].concat()),
            )
        }
        .into(),
    ]);
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.edit")]
fn an_edit_without_its_positions_or_past_the_value_is_refused() {
    let mut actions = stored(&bytes_of(LARGE));
    actions.extend([
        BlobEdit {
            at: None,
            ..edit(
                0,
                10,
                b"new",
                refused(400, "an edit needs the byte positions at and resume"),
            )
        }
        .into(),
        BlobEdit {
            resume: None,
            ..edit(
                0,
                10,
                b"new",
                refused(400, "an edit needs the byte positions at and resume"),
            )
        }
        .into(),
        edit(
            10,
            5,
            b"new",
            refused(
                400,
                "blob edit out of bounds: bytes 10 to 5 of a value of 204800",
            ),
        )
        .into(),
        edit(
            LARGE,
            LARGE + 1,
            b"new",
            refused(
                400,
                "blob edit out of bounds: bytes 204800 to 204801 of a value of 204800",
            ),
        )
        .into(),
    ]);
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.edit")]
fn only_who_may_read_the_value_edits_it() {
    let value = bytes_of(LARGE);
    let changed = [&b"new"[..], &value[10..]].concat();
    over_http(vec![
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..acting_as(1)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from("type Recording @policy(id: \""),
                Text::reference("policy"),
                Text::from("\", resource: \"recordings\") { title: String audio: Blob }"),
            ]),
            ..Default::default()
        }
        .into(),
        stores(
            json!({ "title": "talk", "audio": STANDARD.encode(&value) }),
            Common {
                retry: true,
                ..acting_as(1)
            },
        ),
        BlobEdit {
            common: acting_as(2),
            ..edit(
                0,
                10,
                b"new",
                refused(
                    404,
                    m::substring("document not found or not authorized: bae-"),
                ),
            )
        }
        .into(),
        BlobEdit {
            common: acting_as(1),
            ..edit(0, 10, b"new", answers(&changed))
        }
        .into(),
    ]);
}
