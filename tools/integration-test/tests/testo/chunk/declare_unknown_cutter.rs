//! `@chunk` refuses a cutter it cannot cut with (`defra.chunk.declare.unknown_cutter`).

use integration_test::actions::AddCollection;
use integration_test::test_case::TestCase;

#[test]
#[mantra_macros::req_test("defra.chunk.declare.unknown_cutter")]
#[mantra_macros::req_test("defra.chunk.cutter.identity")]
fn chunk_is_refused_with_a_cutter_this_node_lacks() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: r#"type Note { body: String @chunk(cutter: "scenes") }"#.into(),
            expected_error: Some(
                "@chunk cutter 'scenes' is not provided by this node, which provides 'text'. Upgrade the node to write or check these chunks. Field: Note.body"
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Note { body: String }".into(),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.declare.unknown_cutter")]
fn chunk_is_refused_with_a_cutter_that_is_not_a_string() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Note { body: String @chunk(cutter: 5) }".into(),
            expected_error: Some("@chunk cutter must be a string. Field: Note.body".into()),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Note { body: String }".into(),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
