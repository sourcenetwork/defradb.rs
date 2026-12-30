//! Continue both edits on the original document after reopening its store.

use integration_test::actions::{AddCollection, AddDoc, NewNode, Request, Restart};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

fn edit_note(input: &str) -> Request {
    Request {
        request: format!(
            "mutation($ids: [ID!]!) {{ update_Note(docID: $ids, input: {input}) {{ _docID }} }}"
        )
        .into(),
        variables: Some(json!({"ids": [m::r("note")]})),
        expected_data: json!({"update_Note": [{"_docID": m::r("note")}]}),
        ..Default::default()
    }
}

fn note_is(body: &str, meta: Value) -> Request {
    Request {
        request: "query($ids: [ID!]!) { Note(docID: $ids) { _docID body meta } }".into(),
        variables: Some(json!({"ids": [m::r("note")]})),
        expected_data: json!({"Note": [{"_docID": m::r("note"), "body": body, "meta": meta}]}),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.crdt.edit_after_restart")]
fn text_and_json_remain_editable_after_restart() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            NewNode {
                database_dir: Some(String::new()),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Note { body: String @crdt(type: text) meta: JSON @crdt(type: json) }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({"body": "hello world", "meta": {"a": 1, "b": 1}})),
                common: Common {
                    capture: captures([("note", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            edit_note(r#"{insert: {body: {at: 6, value: "brave "}}, set: {meta: {a: 2}}}"#).into(),
            Restart::default().into(),
            note_is("hello brave world", json!({"a": 2, "b": 1})).into(),
            edit_note("{delete: {body: {at: 0, length: 6}}, set: {meta: {b: 3}}}").into(),
            note_is("brave world", json!({"a": 2, "b": 3})).into(),
            Restart::default().into(),
            note_is("brave world", json!({"a": 2, "b": 3})).into(),
        ],
        ..Default::default()
    }
    .execute();
}
