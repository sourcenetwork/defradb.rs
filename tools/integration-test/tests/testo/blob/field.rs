//! `@pieces` is refused off a `Blob` field (`defra.blob.pieces.field`).

use integration_test::test_case::TestCase;

use super::support::{add, recording, refuses};

fn not_a_blob(field: &str) -> String {
    format!("@pieces is only allowed on a Blob field. Field: {field}")
}

const SIZES: &str = "@pieces(min: 64, avg: 128, max: 512)";

#[test]
#[mantra_macros::req_test("defra.blob.pieces.field")]
fn pieces_is_refused_off_a_blob_field() {
    TestCase::from_actions(vec![
        refuses(
            &format!("type Recording {{ title: String {SIZES} audio: Blob }}"),
            &not_a_blob("Recording.title"),
        ),
        refuses(
            &format!("type Recording {{ title: String meta: JSON {SIZES} }}"),
            &not_a_blob("Recording.meta"),
        ),
        refuses(
            &format!("type Recording {{ title: String n: Int {SIZES} }}"),
            &not_a_blob("Recording.n"),
        ),
        refuses(
            &format!(
                "type Recording {{ title: String audio: Blob }} \
                 type Album {{ name: String recording: Recording {SIZES} }}"
            ),
            &not_a_blob("Album.recording"),
        ),
        add(recording(None)),
    ])
    .execute();
}
