//! A peer without the key cannot make a `Materialized` view take a decrypted
//! value (`defra.view.encrypted_skip`): once a document held an encrypted
//! block, no later block brings it back into the view.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, NewNode, PushLosingUpdate, RefreshViews, Request,
    UpdateDoc,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn user(name: &str, encrypted: &[&str]) -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({"name": name})),
        encrypted_fields: Some(encrypted.iter().map(|f| f.to_string()).collect()),
        common: Common {
            capture: captures([(name, "/docID")]),
            ..on("db0")
        },
        ..Default::default()
    }
    .into()
}

/// What `collection` returns, in name order.
fn returns(collection: &str, rows: Value) -> Actions {
    Request {
        request: format!("query {{ {collection}(order: {{name: ASC}}) {{ name }} }}").into(),
        expected_data: json!({ collection: rows }),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(30_000),
                ..Default::default()
            }),
            ..on("db0")
        },
        ..Default::default()
    }
    .into()
}

/// The node holds `Fred`'s key. The peer's block takes the place of his
/// encrypted one without changing his name, so his current blocks are all
/// plaintext while the node still holds the name it decrypted.
#[test]
#[mantra_macros::req_test("defra.view.encrypted_skip")]
fn a_plaintext_block_over_an_encrypted_one_does_not_bring_the_document_back() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        actions: [
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type User { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            user("John", &[]),
            user("Fred", &["name"]),
            UpdateDoc {
                collection: "User".into(),
                doc_id: Text::reference("Fred"),
                doc_map: json!({"name": "Freda"}),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "User { name }".into(),
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            returns("UserView", json!([{"name": "John"}])),
            PushLosingUpdate {
                collection: "User".into(),
                doc_id: Text::reference("Fred"),
                field: "name".into(),
                value: "Mallory".into(),
                common: on("db0"),
            }
            .into(),
            returns("User", json!([{"name": "Freda"}, {"name": "John"}])),
            RefreshViews {
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            returns("UserView", json!([{"name": "John"}])),
        ]
        .into_iter()
        .map(|action: Actions| action.into())
        .collect(),
        ..Default::default()
    }
    .execute();
}
