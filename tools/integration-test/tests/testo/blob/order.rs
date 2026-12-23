//! Sizes that are not in order are refused (`defra.blob.pieces.order`).

use integration_test::test_case::TestCase;

use super::support::{add, recording, refuses};

const ERROR: &str =
    "@pieces sizes must be min <= avg <= max, got 128, 64, 512. Field: Recording.audio";

#[test]
#[mantra_macros::req_test("defra.blob.pieces.order")]
fn sizes_that_are_not_in_order_are_refused() {
    TestCase::from_actions(vec![
        refuses(&recording(Some((128, 64, 512))), ERROR),
        add(recording(None)),
    ])
    .execute();
}
