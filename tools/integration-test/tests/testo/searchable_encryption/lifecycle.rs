use integration_test::actions::{
    AddCollection, AddDoc, AddReplicator, DeleteEncryptedIndex, NewEncryptedIndex, NewNode,
    Request, TxnBegin, TxnDiscard, UpdateDoc, WaitForPeersEvents, WaitForSESync, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn delete_name(txn: Option<usize>) -> DeleteEncryptedIndex {
    DeleteEncryptedIndex {
        collection: "User".into(),
        field_name: "name".into(),
        txn,
        common: on("db1"),
        ..Default::default()
    }
}

fn search(field: &str, value: &str, ids: Value) -> Request {
    Request {
        request: format!(
            r#"query {{ encrypted_User(filter: {{{field}: {{_eq: "{value}"}}}}) {{ docIDs }} }}"#
        )
        .into(),
        expected_data: json!({ "encrypted_User": [{ "docIDs": ids }] }),
        common: on("db0"),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.searchable_encryption.index.lifecycle")]
fn recreating_an_encrypted_index_forgets_old_matches() {
    let mut actions = Vec::new();
    for node in ["db0", "db1"] {
        actions.push(
            NewNode {
                network: true,
                enable_searchable_encryption: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in ["db0", "db1"] {
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: "type User { name: String @encryptedIndex nameLong: String @encryptedIndex }"
                    .into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    let matched = || m::unordered(json!([m::r("user")]));
    actions.extend([
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Alice", "nameLong": "Alice Smith" })),
            is_doc_encrypted: Some(true),
            encrypted_fields: Some(vec![]),
            common: Common {
                retry: true,
                capture: captures([("user", "/docID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("user")),
            common: Common {
                capture: captures([("head", "/cid")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("user")),
            cid: Some(Text::reference("head")),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        WaitForSESync {
            doc_ids: vec![Text::reference("user")],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        search("name", "Alice", matched()).into(),
        TxnBegin {
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        delete_name(Some(0)).into(),
        TxnDiscard {
            txn: 0,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        search("name", "Alice", matched()).into(),
        delete_name(None).into(),
        search("name", "Alice", m::length(0)).into(),
        search("nameLong", "Alice Smith", matched()).into(),
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference("user"),
            doc_map: json!({ "name": "Ally" }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { User { name } }".into(),
            expected_data: json!({ "User": [{ "name": "Ally" }] }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewEncryptedIndex {
            collection: "User".into(),
            field_name: "name".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        search("name", "Alice", m::length(0)).into(),
        search("nameLong", "Alice Smith", matched()).into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        without_db: true,
        ..Default::default()
    }
    .execute();
}
