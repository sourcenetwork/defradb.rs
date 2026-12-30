//! Unique-index errors name only the writer (`defra.index.unique_writer`).
//! DocIDs are content-addressed, so the writer's DocID in the text is fixed.

use integration_test::actions::{Actions, AddCollection, AddDoc, UpdateDoc};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

const VIOLATION: &str = "can not index a doc's field(s) that violates unique index";

fn add(name: &str, age: i64, capture: Option<&str>, error: Option<String>) -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": name, "age": age })),
        expected_error: error,
        common: Common {
            capture: capture.map_or_else(Default::default, |c| captures([(c, "/docID")])),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.index.unique_writer")]
fn a_unique_index_error_names_the_writer_and_its_value() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type User { name: String @index(unique: true) age: Int }".into(),
            ..Default::default()
        }
        .into(),
        add("alice", 1, Some("holder"), None),
        add(
            "alice",
            2,
            None,
            Some(format!("{VIOLATION}. DocID: {ALICE_2}, name: alice")),
        ),
        add("bob", 3, Some("bob"), None),
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference("bob"),
            doc_map: json!({ "name": "alice" }),
            expected_error: Some(format!(
                "failed to update index: {VIOLATION}. DocID: {BOB_3}, name: alice. IndexName: User_name_ASC"
            )),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

async fn unique_error(node: &defra_node::Node, request: &str) -> String {
    let response = node.execute(request).await;
    assert_eq!(response.errors.len(), 1, "{request}: {response:?}");
    let error = response.errors.into_iter().next().unwrap();
    assert_eq!(
        error.extensions.as_ref().unwrap().code,
        "UNIQUE_CONSTRAINT_VIOLATION"
    );
    error.message
}

async fn data(node: &defra_node::Node, request: &str) -> serde_json::Value {
    let response = node.execute(request).await;
    assert!(
        response.errors.is_empty(),
        "{request}: {:?}",
        response.errors
    );
    response.data.unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.unique_writer")]
fn a_conflict_names_one_whole_index_and_preserves_both_keys() {
    workers::block_on(async {
        let node = defra_node::Node::builder().build().await.unwrap();
        let sdl = "type User { name: String @index(unique: true) age: Int @index(unique: true) }";
        node.add_collection(sdl).await.unwrap();
        let seed = r#"mutation { add_User(input: [
            {name:"a",age:1}, {name:"b",age:2}, {name:"c",age:3}
        ]) { _docID name age } }"#;
        let rows = data(&node, seed).await;
        let original = &rows["add_User"];
        let writer = original[2]["_docID"].as_str().unwrap();
        let query = "{ User(order: {age: ASC}) { _docID name age } }";
        assert_eq!(&data(&node, query).await["User"], original);
        let update = format!(
            r#"mutation {{
            update_User(docIDs:["{writer}"], input:{{name:"a",age:2}}) {{ _docID }}
        }}"#
        );
        let error = unique_error(&node, &update).await;
        // Either index can be visited first, but its field and name must agree.
        let prefix = format!("failed to update index: {VIOLATION}. DocID: {writer}, ");
        let conflict = error
            .strip_prefix(&prefix)
            .unwrap_or_else(|| panic!("{error}"));
        assert!(
            matches!(
                conflict,
                "name: a. IndexName: User_name_ASC" | "age: 2. IndexName: User_age_ASC"
            ),
            "{error}"
        );
        assert_eq!(&data(&node, query).await["User"], original);

        for (name, age, key) in [("c", 4, "name: c"), ("d", 3, "age: 3")] {
            let request = format!(
                r#"mutation {{ add_User(input:{{name:"{name}",age:{age}}}) {{ _docID }} }}"#
            );
            let error = unique_error(&node, &request).await;
            assert!(error.ends_with(&format!(", {key}")), "{error}");
        }
        let retry = r#"mutation { add_User(input:{name:"d",age:4}) { _docID name age } }"#;
        let added = data(&node, retry).await;
        let fourth = &added["add_User"][0];
        assert_eq!(fourth["name"], "d");
        assert_eq!(fourth["age"], 4);
        assert_eq!(
            data(&node, query).await,
            json!({"User":[original[0], original[1], original[2], fourth]})
        );
        node.shutdown().await.unwrap();
    })
    .unwrap();
}
/// The DocID of `{"name":"alice","age":2}`, the writer.
const ALICE_2: &str = "bae-0dd8fc64-0dc2-54f5-b156-52e560dff6f3";
/// The DocID of `{"name":"bob","age":3}`, the writer of the update.
const BOB_3: &str = "bae-f2895d11-b901-58b7-843c-61b2ecc65816";
