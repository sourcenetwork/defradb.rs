//! A minimum piece below 4 KiB is refused (`defra.blob.pieces.min`).

use integration_test::test_case::TestCase;

use super::support::{add, recording, refuses};

const ERROR: &str = "@pieces min must be at least 4 KiB, got 2. Field: Recording.audio";

#[test]
#[mantra_macros::req_test("defra.blob.pieces.min")]
fn a_minimum_piece_below_four_kib_is_refused() {
    TestCase::from_actions(vec![
        refuses(&recording(Some((2, 128, 512))), ERROR),
        add(recording(Some((4, 4, 4)))),
    ])
    .execute();
}
