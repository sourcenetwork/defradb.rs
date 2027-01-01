//! The reference Go node does not expose Rust's `_cursor` selection.

use integration_test::actions::{AddCollection, AddDoc, NewNode, Request};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use serde_json::json;

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

#[test]
#[mantra_macros::req_test("defra.query.cursor.fragment_path")]
fn cursor_fragments_can_be_reused_on_separate_paths() {
    let mut scenario = TestCase::from_actions(vec![
        AddCollection {
            sdl: "type User { name: String age: Int @index }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"name": "bob", "age": 30})),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"name": "alice", "age": 20})),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"query {
                firstPage: _cursor {
                    User(first: 1, order: [{age: ASC}]) { name }
                    ...PageMetadata
                }
                fullPage: _cursor {
                    User(first: 2, order: [{age: ASC}]) { name }
                    ...PageMetadata
                }
            }
            fragment PageMetadata on CursorQuery { _pageInfo { ...PageStatus } }
            fragment PageStatus on PageInfo { hasNext endCursor }"#
                .into(),
            expected_data: json!({
                "firstPage": {
                    "User": [{"name": "alice"}],
                    "_pageInfo": {"hasNext": true, "endCursor": m::nonempty_string()},
                },
                "fullPage": {
                    "User": [{"name": "alice"}, {"name": "bob"}],
                    "_pageInfo": {"hasNext": false, "endCursor": m::nonempty_string()},
                },
            }),
            ..Default::default()
        }
        .into(),
    ]);
    scenario.id = integration_test::scenario_id!();
    scenario.client_types = Some(RUST);
    scenario.execute();
}

#[test]
#[mantra_macros::req_test("defra.query.cursor.fragment_path")]
fn cursor_nesting_uses_the_configured_limit() {
    // A deliberately low limit makes two ordinary fragments enough to check both cases.
    let mut scenario = TestCase::from_actions(vec![
        NewNode {
            query_max_fragment_nesting: Some(1),
            ..Default::default()
        }
        .into(),
        super::collection(super::USERS),
        super::query(
            "query { _cursor { ...Page } } fragment Page on CursorQuery { User(first: 1) { name } _pageInfo { ...Status } } fragment Status on PageInfo { hasNext }",
            json!({"_cursor": {"User": [], "_pageInfo": {"hasNext": false}}}),
        ).into(),
        super::query(
            "query { _cursor { ...Page } } fragment Page on CursorQuery { User(first: 1) { ...Name } } fragment Name on User { name }",
            json!({"_cursor": {"User": []}}),
        )
        .into(),
        super::fails(
            "query { _cursor { ...Page } } \
             fragment Page on CursorQuery { ...First } \
             fragment First on CursorQuery { User(first: 1) { ...Name } } fragment Name on User { name }",
            "query nests fragments more than 1 deep",
        ),
    ]);
    scenario.id = integration_test::scenario_id!();
    scenario.client_types = Some(RUST);
    scenario.execute();
}
