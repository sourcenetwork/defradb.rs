//! A `Materialized` Single view skips a source document whose composite block,
//! or a block of any of its fields, is encrypted: it has no output and is no
//! group's member, whether or not the view reads that field and whether or not
//! this node holds the key.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDoc, AddView, ConnectPeers, NewNode,
    PatchCollection, Request, TxnBegin, TxnCommit,
};
use integration_test::scenario::{Common, Eventually};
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
fn a_view_skips_a_document_whose_unread_field_is_encrypted() {
    run(
        integration_test::scenario_id!(),
        vec![
            users(),
            user(json!({"name": "John", "age": 21}), false, &[]),
            user(json!({"name": "Fred", "age": 30}), false, &["name"]),
            view("age", "Int"),
            output("age", json!([{"age": 21}])),
        ],
    );
}

/// A migration copies an encrypted field into a new one, and a transaction
/// that reads the migrated document stores it. The new field has no block of
/// its own, so only the field it was copied from shows that it was encrypted.
#[test]
#[mantra_macros::req_test("defra.view.encrypted_skip")]
fn a_view_skips_a_document_whose_read_field_a_migration_took_from_an_encrypted_one() {
    run(
        integration_test::scenario_id!(),
        vec![
            AddCollection {
                sdl: "type Users { name: String age: Int }".into(),
                ..Default::default()
            }
            .into(),
            user(json!({"name": "John", "age": 21}), false, &[]),
            user(json!({"name": "Fred", "age": 30}), false, &["name"]),
            PatchCollection {
                patch: r#"[{"op": "add", "path": "/Users/Fields/-", "value": {"Name": "alias", "Kind": "String"}}]"#
                    .into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({"src": "name", "dst": "alias"}),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                }),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            Request {
                txn: Some(0),
                request: "query { Users(order: {age: ASC}) { alias } }".into(),
                expected_data: json!({"Users": [{"alias": "John"}, {"alias": "Fred"}]}),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            view("alias", "String"),
            output("alias", json!([{"alias": "John"}])),
        ],
    );
}

/// db1 computes the view over documents db0 created. It fetched `Fred`'s key
/// and returns him from `Users`, but his blocks arrived encrypted.
#[test]
#[mantra_macros::req_test("defra.view.encrypted_skip")]
fn a_view_skips_an_encrypted_document_another_node_created() {
    let on = |node: &str| Common {
        node: Some(node.into()),
        ..Default::default()
    };
    let node = |name: &str| -> Actions {
        NewNode {
            network: true,
            kms: true,
            common: on(name),
            ..Default::default()
        }
        .into()
    };
    let users = |name: &str| -> Actions {
        AddCollection {
            sdl: "type Users { name: String age: Int }".into(),
            common: on(name),
            ..Default::default()
        }
        .into()
    };
    let user = |name: &str, encrypted: &[&str]| -> Actions {
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({"name": name, "age": 30})),
            encrypted_fields: Some(encrypted.iter().map(|f| f.to_string()).collect()),
            common: on("db0"),
            ..Default::default()
        }
        .into()
    };
    let returns = |collection: &str, field: &str, rows: Value| -> Actions {
        Request {
            request: format!("query {{ {collection}(order: {{{field}: ASC}}) {{ {field} }} }}")
                .into(),
            expected_data: json!({ collection: rows }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(30_000),
                    ..Default::default()
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: [
            node("db0"),
            node("db1"),
            users("db0"),
            users("db1"),
            ConnectPeers {
                target: "db0".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollectionSubscription {
                collections: vec!["Users".into()],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            user("John", &[]),
            user("Fred", &["name"]),
            returns("Users", "name", json!([{"name": "Fred"}, {"name": "John"}])),
            AddView {
                query: "Users { age }".into(),
                sdl: "type Output @storage(mode: Materialized) { age: Int }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            returns("Output", "age", json!([{"age": 30}])),
        ]
        .into_iter()
        .map(|action: Actions| action.into())
        .collect(),
        ..Default::default()
    }
    .execute();
}
