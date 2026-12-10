//! `@chunk` cuts with the cutter it names (`defra.chunk.declare.cutter`).

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.chunk.declare.cutter")]
#[mantra_macros::req_test("defra.chunk.cutter.interface")]
fn chunk_cuts_the_text_it_names() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: r#"type Note { body: String @chunk(cutter: "text") }"#.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "body": "Some text." })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Note__body_chunk { text } }".into(),
            expected_data: json!({ "Note__body_chunk": [{ "text": "Some text." }] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
