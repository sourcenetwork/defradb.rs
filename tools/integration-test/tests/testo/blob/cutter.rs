//! A cutter this build cannot run is refused (`defra.blob.pieces.cutter`).

use integration_test::actions::{Actions, PatchCollection};
use integration_test::test_case::TestCase;

use super::support::{add, lists_pieces, pieces, recording};

/// A patch adding a `Blob` field with `cutter` and version `1`, over sizes
/// that follow the rules: the cutter alone decides the refusal.
fn adds_video_with_cutter(cutter: &str) -> Actions {
    PatchCollection {
        patch: format!(
            r#"[{{"op": "add", "path": "/Recording/Fields/-", "value":
                {{"Name": "video", "Kind": "Blob", "Typ": "lww",
                  "Pieces": {{"Cutter": "{cutter}", "Version": 1, "MinKiB": 64, "AvgKiB": 128, "MaxKiB": 512}}}}}}]"#
        )
        .into(),
        expected_error: Some(format!(
            "@pieces cutter must be fastcdc version 1, got {cutter} version 1. Field: Recording.video"
        )),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.cutter")]
fn a_patch_naming_a_cutter_this_build_cannot_run_is_refused() {
    TestCase::from_actions(vec![
        add(recording(Some((64, 128, 512)))),
        adds_video_with_cutter("no-such-cutter"),
        lists_pieces("Recording", "audio", pieces(64, 128, 512)),
    ])
    .execute();
}
