//! A field that names no cutter cuts with the text cutter (`defra.chunk.cutter.default`).

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

const TEXT: &str = "Some text.";

#[test]
#[mantra_macros::req_test("defra.chunk.cutter.default")]
fn a_field_that_names_no_cutter_cuts_as_text_did_before() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Note { body: String @chunk }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "body": TEXT })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Note__body_chunk { hash text } }".into(),
            expected_data: json!({ "Note__body_chunk": [{
                "hash": "13b4c5aecd1b6d749afcee968fbf9c80f1ed1bbdbe1aaf25cb34ebd01144bbe9",
                "text": TEXT,
            }] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
