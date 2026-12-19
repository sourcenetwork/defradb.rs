//! The sizes cannot change between collection versions (`defra.blob.pieces.immutable`).

use integration_test::actions::{Actions, AddDoc, PatchCollection, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::support::{add, lists_pieces, pieces, recording};

/// The `Recording` version the refused patch would have changed: the field's
/// sizes are in its definition, so they fix the ID.
const VERSION_ID: &str = "bafyreia3bab3cplimfpd3zabb2yiizb3wxnlyd232mdjy6llbai2xhyypq";

/// Other sizes on the field, which the patch names by field name since a
/// version sorts its fields by name after `_docID`.
fn patches_pieces(max_kib: u32) -> Actions {
    PatchCollection {
        patch: format!(
            r#"[{{"op": "replace", "path": "/Recording/Fields/audio/Pieces", "value":
                {{"Cutter": "fastcdc", "Version": 1, "MinKiB": 64, "AvgKiB": 128, "MaxKiB": {max_kib}}}}}]"#
        )
        .into(),
        expected_error: Some(format!(
            "piece settings cannot change between versions. Collection: Recording, \
             Version: {VERSION_ID}, Changed: the @pieces sizes"
        )),
        ..Default::default()
    }
    .into()
}

/// The refusal of `patch`, which names the `@pieces` rule the patch breaks.
fn refuses_patch(patch: &str, error: &str) -> Actions {
    PatchCollection {
        patch: patch.into(),
        expected_error: Some(error.into()),
        ..Default::default()
    }
    .into()
}

/// A patch that adds a `Blob` field, with `pieces` written into its value when
/// given. Nothing in the SDL ran for it, so the patch is held to the rules.
fn adds_video(pieces: &str) -> String {
    let pieces = match pieces.is_empty() {
        true => String::new(),
        false => format!(", \"Pieces\": {pieces}"),
    };
    format!(
        r#"[{{"op": "add", "path": "/Recording/Fields/-",
            "value": {{"Name": "video", "Kind": "Blob", "Typ": "lww"{pieces}}}}}]"#
    )
}

/// A patch that gives the field other sizes and then another name. The sizes
/// come first only because the operations apply in order.
const RESIZED_THEN_RENAMED: &str = r#"[{"op": "replace", "path": "/Recording/Fields/audio/Pieces", "value": {"Cutter": "fastcdc", "Version": 1, "MinKiB": 64, "AvgKiB": 128, "MaxKiB": 1024}}, {"op": "replace", "path": "/Recording/Fields/audio/Name", "value": "track"}]"#;

#[test]
#[mantra_macros::req_test("defra.blob.pieces.immutable")]
fn the_sizes_cannot_change_between_versions() {
    TestCase::from_actions(vec![
        add(recording(Some((64, 128, 512)))),
        patches_pieces(1024),
        lists_pieces("Recording", "audio", pieces(64, 128, 512)),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_patch_may_add_a_blob_with_valid_sizes() {
    // Sizes other than the ones `audio` holds, so the record proves the patch's
    // own settings were kept rather than the collection's existing ones reused.
    TestCase::from_actions(vec![
        add(recording(Some((64, 128, 512)))),
        PatchCollection {
            patch: adds_video(
                r#"{"Cutter": "fastcdc", "Version": 1, "MinKiB": 32, "AvgKiB": 64, "MaxKiB": 256}"#,
            )
            .into(),
            ..Default::default()
        }
        .into(),
        lists_pieces("Recording", "video", pieces(32, 64, 256)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "take", "audio": "00AA", "video": "00FF" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording { title audio video } }".into(),
            expected_data: json!({
                "Recording": [{ "title": "take", "audio": "00AA", "video": "00FF" }]
            }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_patch_may_not_add_a_blob_without_sizes() {
    TestCase::from_actions(vec![
        add(recording(Some((64, 128, 512)))),
        refuses_patch(
            &adds_video(""),
            "@pieces is required on a Blob field. Field: Recording.video",
        ),
        lists_pieces("Recording", "audio", pieces(64, 128, 512)),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_patch_may_not_add_a_blob_with_sizes_out_of_range() {
    TestCase::from_actions(vec![
        add(recording(Some((64, 128, 512)))),
        refuses_patch(
            &adds_video(
                r#"{"Cutter": "fastcdc", "Version": 1, "MinKiB": 512, "AvgKiB": 128, "MaxKiB": 64}"#,
            ),
            "@pieces sizes must be min <= avg <= max, got 512, 128, 64. Field: Recording.video",
        ),
        lists_pieces("Recording", "audio", pieces(64, 128, 512)),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.immutable")]
fn a_rename_cannot_carry_a_size_change() {
    TestCase::from_actions(vec![
        add(recording(Some((64, 128, 512)))),
        refuses_patch(
            RESIZED_THEN_RENAMED,
            "piece settings cannot change between versions",
        ),
        lists_pieces("Recording", "audio", pieces(64, 128, 512)),
    ])
    .execute();
}
