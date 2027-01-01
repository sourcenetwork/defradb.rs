//! A Blob inside a group answers its own members (`defra.blob.read`,
//! `defra.blob.read.cap`). Go's Blob has none.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{Actions, AddDoc, AddView, RefreshViews, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::support::add;

/// The node's default cap on the value bytes one `bytes` answer carries.
const CAP: usize = 1_048_576;

fn rec(title: &str, n: i64, audio: &[u8]) -> Actions {
    AddDoc {
        collection: "Rec".into(),
        doc_map: Some(json!({ "title": title, "n": n, "audio": STANDARD.encode(audio) })),
        ..Default::default()
    }
    .into()
}

fn answers(request: &str, expected_data: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data,
        ..Default::default()
    }
    .into()
}

fn refused(request: &str, error: &str) -> Actions {
    Request {
        request: request.into(),
        expected_error: Some(error.into()),
        ..Default::default()
    }
    .into()
}

fn run(actions: Vec<Actions>) {
    let mut all = vec![add("type Rec { title: String n: Int audio: Blob }".into())];
    all.extend(actions);
    TestCase {
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(all)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_blob_in_a_group_answers_its_own_members() {
    let hello = json!({ "hash": m::cid(), "size": 5, "bytes": "aGVsbG8=" });
    run(vec![
        rec("x", 7, b"hello"),
        answers(
            "query { Rec(groupBy: [title]) { title GROUP { n audio { hash size bytes } } } }",
            json!({ "Rec": [{ "title": "x", "GROUP": [{ "n": 7, "audio": hello }] }] }),
        ),
        answers(
            "query { Rec(groupBy: [title]) { GROUP { audio { size bytes(offset: 1, length: 2) } } } }",
            json!({ "Rec": [{ "GROUP": [{ "audio": { "size": 5, "bytes": "ZWw=" } }] }] }),
        ),
        answers(
            "query { Rec(groupBy: [title]) { title GROUP(groupBy: [n]) { n GROUP { audio { size } } } } }",
            json!({ "Rec": [{
                "title": "x",
                "GROUP": [{ "n": 7, "GROUP": [{ "audio": { "size": 5 } }] }]
            }] }),
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_blob_in_a_group_without_its_members_is_refused() {
    let error = "Field \"audio\" of type \"Blob\" must have a selection of subfields";
    run(vec![
        rec("x", 7, b"hello"),
        refused("query { Rec(groupBy: [title]) { GROUP { audio } } }", error),
        refused(
            "query { Rec(groupBy: [title]) { GROUP(groupBy: [n]) { n GROUP { audio } } } }",
            error,
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.read.cap")]
fn a_blob_in_a_group_is_capped() {
    run(vec![
        rec("big", 1, &vec![7; CAP + 1]),
        refused(
            "query { Rec(groupBy: [title]) { GROUP { audio { bytes } } } }",
            "bytes response size exceeds the cap. Field: Rec.audio",
        ),
        answers(
            "query { Rec(groupBy: [title]) { GROUP { audio { size } } } }",
            json!({ "Rec": [{ "GROUP": [{ "audio": { "size": CAP + 1 } }] }] }),
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.view")]
fn a_view_over_groups_reads_their_blobs() {
    let source = "Rec(groupBy: [title]) { title recs: GROUP { audio { hash size bytes } } }";
    let sdl = |name: &str, mode: &str| {
        format!(
            "type {name} @storage(mode: {mode}) {{ title: String recs: [{name}Rec] }}\n\
             interface {name}Rec {{ audio: Blob }}"
        )
    };
    let view = |query: &str, name: &str, mode: &str, expected_error: Option<String>| {
        AddView {
            query: query.into(),
            sdl: sdl(name, mode).into(),
            expected_error,
            ..Default::default()
        }
        .into()
    };
    let read = |name: &str| {
        answers(
            &format!("query {{ {name} {{ title recs {{ audio {{ size bytes }} }} }} }}"),
            json!({ name: [{
                "title": "x",
                "recs": [{ "audio": { "size": 5, "bytes": "aGVsbG8=" } }]
            }] }),
        )
    };
    run(vec![
        rec("x", 7, b"hello"),
        view(source, "Live", "OnDemand", None),
        view(source, "Kept", "Dagless", None),
        view(source, "Stored", "Materialized", None),
        RefreshViews::default().into(),
        read("Live"),
        read("Kept"),
        read("Stored"),
        view(
            "Rec(groupBy: [title]) { title recs: GROUP { audio } }",
            "Bare",
            "OnDemand",
            Some("Field \"audio\" of type \"Blob\" must have a selection of subfields".into()),
        ),
    ]);
}
