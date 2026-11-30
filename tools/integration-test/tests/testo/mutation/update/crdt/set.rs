//! Set CRDT fields: create, add, remove, re-add and replace through GraphQL.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn query(tags: serde_json::Value) -> Actions {
    Request {
        request: "query { Item { name tags } }".into(),
        expected_data: json!({ "Item": [{ "name": "one", "tags": tags }] }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.field")]
fn set_create_and_replace_sort_and_deduplicate() {
    let actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Item { name: String tags: [String!] @crdt(type: set) }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({ "name": "one", "tags": ["b", "a", "a"] })),
            ..Default::default()
        }
        .into(),
        query(json!(["a", "b"])),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {tags: ["c", "b", "b"]}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!(["b", "c"])),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {tags: []}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!([])),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.merge")]
fn set_add_remove_replace_and_readd() {
    let actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Item { name: String tags: [String!] @crdt(type: set) }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({ "name": "one", "tags": ["a"] })),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {add: {tags: ["b", "c"]}}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!(["a", "b", "c"])),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {remove: {tags: ["a", "a"]}}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!(["b", "c"])),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {add: {tags: ["a"]}}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!(["a", "b", "c"])),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {tags: ["b"]}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!(["b"])),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn set_is_refused_on_a_scalar_field() {
    TestCase::from_actions(vec![AddCollection {
        sdl: "type Item { tags: String @crdt(type: set) }".into(),
        expected_error: Some("CRDT type set can't be assigned to field kind String".into()),
        ..Default::default()
    }
    .into()])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn set_add_and_remove_take_lists() {
    let actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Item { name: String tags: [String!] @crdt(type: set) }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({ "name": "one", "tags": ["a"] })),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {add: {tags: "b"}}) { _docID } }"#
                    .into(),
            expected_error: Some("`add` on `tags` takes a list of elements".into()),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {remove: {tags: "a"}}) { _docID } }"#
                    .into(),
            expected_error: Some("`remove` on `tags` takes a list of elements".into()),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn non_set_fields_refuse_add_and_remove() {
    let actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Item { name: String tags: [String!] }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({ "name": "one", "tags": ["a"] })),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {add: {tags: ["b"]}}) { _docID } }"#
                    .into(),
            expected_error: Some("LwwRegister fields do not support add".into()),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {remove: {tags: ["a"]}}) { _docID } }"#
                    .into(),
            expected_error: Some("LwwRegister fields do not support remove".into()),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}
