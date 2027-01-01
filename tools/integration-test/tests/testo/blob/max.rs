//! A maximum piece above 4096 KiB is refused (`defra.blob.pieces.max`).

use integration_test::test_case::TestCase;

use super::support::{add, recording, refuses};

const ERROR: &str = "@pieces max must be at most 4096 KiB, got 8192. Field: Recording.audio";

#[test]
#[mantra_macros::req_test("defra.blob.pieces.max")]
fn a_maximum_piece_above_4096_kib_is_refused() {
    TestCase::from_actions(vec![
        refuses(&recording(Some((64, 128, 8192))), ERROR),
        add(recording(Some((64, 128, 4096)))),
    ])
    .execute();
}
