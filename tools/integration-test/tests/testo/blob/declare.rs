//! `@pieces` records the cutter, its version and the sizes (`defra.blob.pieces.declare`).

use integration_test::test_case::TestCase;

use super::support::{add, lists_pieces, pieces, recording};

#[test]
#[mantra_macros::req_test("defra.blob.pieces.declare")]
fn pieces_records_the_cutter_its_version_and_the_sizes() {
    // Sizes that differ from the defaults, so the record proves the SDL's sizes
    // were read rather than the defaults written in. The second collection
    // takes another three, so nothing short of reading them answers both.
    TestCase::from_actions(vec![
        add(recording(Some((32, 64, 128)))),
        lists_pieces("Recording", "audio", pieces(32, 64, 128)),
        add(
            "type Album { title: String audio: Blob @pieces(min: 256, avg: 512, max: 1024) }"
                .to_owned(),
        ),
        lists_pieces("Album", "audio", pieces(256, 512, 1024)),
    ])
    .execute();
}
