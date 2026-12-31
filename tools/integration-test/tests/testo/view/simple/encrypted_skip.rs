//! A `Materialized` Single view skips a source document whose composite block,
//! or a block of a field the view reads, is encrypted: it has no output and is
//! no group's member, whether or not this node holds the key.

use integration_test::actions::{Actions, AddCollection, AddDoc, AddView, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn users() -> Actions {
    AddCollection {
        sdl: "type Users { name: String age: Int }".into(),
        ..Default::default()
    }
    .into()
}

fn user(doc: Value, encrypt_doc: bool, encrypted_fields: &[&str]) -> Actions {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(doc),
        is_doc_encrypted: Some(encrypt_doc),
        encrypted_fields: Some(encrypted_fields.iter().map(|f| f.to_string()).collect()),
        ..Default::default()
    }
    .into()
}

fn view(field: &str, kind: &str) -> Actions {
    AddView {
        query: format!("Users {{ {field} }}").into(),
        sdl: format!("type Output @storage(mode: Materialized) {{ {field}: {kind} }}").into(),
        ..Default::default()
    }
    .into()
}

fn output(field: &str, rows: Value) -> Actions {
    Request {
        request: format!("query {{ Output(order: {{{field}: ASC}}) {{ {field} }} }}").into(),
        expected_data: json!({ "Output": rows }),
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.encrypted_skip")]
fn a_view_skips_a_document_whose_read_field_is_encrypted() {
    run(
        integration_test::scenario_id!(),
        vec![
            users(),
            user(json!({"name": "John", "age": 21}), false, &[]),
            user(json!({"name": "Fred", "age": 30}), false, &["name"]),
            view("name", "String"),
            output("name", json!([{"name": "John"}])),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.encrypted_skip")]
fn a_view_skips_a_document_encrypted_as_a_whole() {
    run(
        integration_test::scenario_id!(),
        vec![
            users(),
            user(json!({"name": "John", "age": 21}), false, &[]),
            user(json!({"name": "Fred", "age": 30}), true, &[]),
            view("age", "Int"),
            output("age", json!([{"age": 21}])),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.encrypted_skip")]
fn a_view_reads_a_document_whose_unread_field_is_encrypted() {
    run(
        integration_test::scenario_id!(),
        vec![
            users(),
            user(json!({"name": "John", "age": 21}), false, &[]),
            user(json!({"name": "Fred", "age": 30}), false, &["name"]),
            view("age", "Int"),
            output("age", json!([{"age": 21}, {"age": 30}])),
        ],
    );
}
