//! A negative size is refused with the value it was given (`defra.blob.pieces.negative`).

use integration_test::test_case::TestCase;

use super::support::{add, recording, refuses};

const NEGATIVE: &str =
    "type Recording { title: String audio: Blob @pieces(min: -1, avg: 128, max: 512) }";

const ERROR: &str =
    "@pieces min must be a non-negative 32-bit integer, got -1. Field: Recording.audio";

#[test]
#[mantra_macros::req_test("defra.blob.pieces.negative")]
fn a_negative_size_is_refused_with_the_value_it_was_given() {
    TestCase::from_actions(vec![
        refuses(NEGATIVE, ERROR),
        // Nothing was stored, so the collection can still be added.
        add(recording(Some((4, 4, 4)))),
    ])
    .execute();
}
