//! A store backup holds a dagless collection; a block backup can't.

use integration_test::actions::{
    Actions, Close, CreateStoreBackup, ExportBackup, NewNode, RestoreStoreBackup, Start,
};
use integration_test::m;
use integration_test::scenario::Text;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::{add, collection, request, update, RUST};

const NEEDS: &str =
    "collection User is @dagless: it keeps no commit history, which a block backup needs";

fn block_backup(collections: &[&str], expected_error: Option<&str>) -> Actions {
    ExportBackup {
        collections: collections.iter().map(|name| (*name).into()).collect(),
        expected_error: expected_error.map(Text::from),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.dagless.backup")]
fn a_store_backup_holds_it_and_a_block_backup_is_refused() {
    let actions = vec![
        NewNode {
            database_dir: Some(String::new()),
            ..Default::default()
        }
        .into(),
        collection(
            "type User @dagless { name: String @index age: Int } type Other { name: String }",
        ),
        add("User", "john", json!({ "name": "John", "age": 21 })),
        update("User", "john", json!({ "age": 22 })),
        add("Other", "other", json!({ "name": "Kept" })),
        block_backup(&[], Some(NEEDS)),
        block_backup(&["User"], Some(NEEDS)),
        block_backup(&["Other"], None),
        CreateStoreBackup {
            expected_data: m::nonempty(),
            ..Default::default()
        }
        .into(),
        update("User", "john", json!({ "age": 99 })),
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        RestoreStoreBackup {
            expected_data: json!({ "restored": 1 }),
            ..Default::default()
        }
        .into(),
        Start::default().into(),
        request(
            r#"query { User(filter: {name: {_eq: "John"}}) { age } }"#,
            json!({ "User": [{ "age": 22 }] }),
        ),
        update("User", "john", json!({ "age": 23 })),
        request("query { User { age } }", json!({ "User": [{ "age": 23 }] })),
    ];
    TestCase {
        client_types: Some(RUST),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
