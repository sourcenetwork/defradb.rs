//! An index on a Blob field finds a value by its hash and size (`defra.blob.index`).

use integration_test::actions::{Actions, AddDoc, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::Text;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::support::add;

/// Go's Blob is a hex string, so these shapes are Rust's alone.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// The BLAKE3 CIDv1 of the five bytes `hello`.
const HELLO: &str = "bafkr4ihkr4ld3m4gqkjf4reryxsy2s5tkbxprqkow6fin2iiyvreuzzab4";

fn case(actions: Vec<Actions>) -> TestCase {
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
}

fn indexed(directive: &str) -> Actions {
    add(format!(
        "type Recording {{ title: String audio: Blob {directive} }}"
    ))
}

fn holds(title: &str, audio: Value) -> Actions {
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

fn answers(request: String, expected: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        common: Common {
            compare: Some(true),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The titles `filter` on `audio` answers, in order.
fn finds(filter: &str, titles: &[&str]) -> Actions {
    let rows: Vec<_> = titles
        .iter()
        .map(|title| json!({ "title": title }))
        .collect();
    answers(
        format!(
            "query {{ Recording(filter: {{audio: {filter}}}, order: {{title: ASC}}) {{ title }} }}"
        ),
        json!({ "Recording": rows }),
    )
}

fn hello() -> String {
    format!("{{hash: \"{HELLO}\", size: 5}}")
}

#[test]
#[mantra_macros::req_test("defra.blob.index")]
fn an_indexed_blob_is_found_by_its_hash_and_size() {
    let hello = hello();
    case(vec![
        indexed("@index"),
        holds("a", json!("aGVsbG8=")),
        holds("b", json!("d29ybGQ=")),
        holds("c", json!(null)),
        holds("d", json!("aGVsbG8=")),
        finds(&format!("{{_eq: {hello}}}"), &["a", "d"]),
        finds(&format!("{{_in: [{hello}]}}"), &["a", "d"]),
        finds(&format!("{{_neq: {hello}}}"), &["b", "c"]),
        finds(&format!("{{_nin: [{hello}]}}"), &["b", "c"]),
        finds("{_eq: null}", &["c"]),
        finds(&format!("{{_eq: {{hash: \"{HELLO}\", size: 6}}}}"), &[]),
        answers(
            format!(
                "query @explain(type: execute) {{
                    Recording(filter: {{audio: {{_eq: {hello}}}}}) {{ title }}
                }}"
            ),
            json!(m::explain_scan(json!({ "indexFetches": 2 }))),
        ),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.index")]
fn an_update_moves_the_index_entry_of_a_blob() {
    let update = |title: &str, audio: &str| {
        UpdateDoc {
            collection: "Recording".into(),
            doc_id: Text::reference(title),
            doc_map: json!({ "audio": audio }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into()
    };
    let filter = format!("{{_eq: {}}}", hello());
    case(vec![
        indexed("@index"),
        holds("a", json!("aGVsbG8=")),
        holds("b", json!("d29ybGQ=")),
        update("a", "d29ybGQ="),
        finds(&filter, &[]),
        update("b", "aGVsbG8="),
        finds(&filter, &["b"]),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.index")]
fn a_unique_index_on_a_blob_refuses_the_same_bytes() {
    case(vec![
        indexed("@index(unique: true)"),
        holds("a", json!("aGVsbG8=")),
        holds("b", json!("d29ybGQ=")),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "c", "audio": "aGVsbG8=" })),
            expected_error: Some(
                "can not index a doc's field(s) that violates unique index.".into(),
            ),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// The index of a JSON field holds no objects, so this one must not be looked up as a Blob.
#[test]
#[mantra_macros::req_test("defra.blob.index")]
fn a_json_object_with_the_keys_of_a_blob_is_compared_whole() {
    let hello = hello();
    let matches = |filter: String| {
        answers(
            format!("query {{ Note(filter: {{body: {filter}}}) {{ title }} }}"),
            json!({ "Note": [{ "title": "a" }] }),
        )
    };
    case(vec![
        add("type Note { title: String body: JSON @index }".to_owned()),
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "title": "a", "body": { "hash": HELLO, "size": 5 } })),
            ..Default::default()
        }
        .into(),
        matches(format!("{{_eq: {hello}}}")),
        matches(format!("{{_in: [{hello}]}}")),
    ])
    .execute();
}
