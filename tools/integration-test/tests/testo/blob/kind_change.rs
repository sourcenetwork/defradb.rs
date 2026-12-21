//! A kind change to or from `Blob` follows the `@pieces` rules
//! (`defra.blob.pieces.enforced`).

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::PatchCollection;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::support::{add, lists_kind, lists_pieces, pieces, recording};

/// A patch replacing the kind of `field` with `kind`, with the copying lens
/// a kind change needs so the kind change itself is allowed.
fn patches_kind(field: &str, kind: &str) -> PatchCollection {
    PatchCollection {
        patch: format!(
            r#"[{{"op": "replace", "path": "/Recording/Fields/{field}/Kind", "value": "{kind}"}}]"#
        )
        .into(),
        lens: Some(Lens {
            lenses: Some(vec![LensModule {
                arguments: json!({ "src": field, "dst": field }),
                path: "bin/lenses/copy.wasm".into(),
            }]),
        }),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_patch_may_not_turn_a_string_field_into_a_blob_without_settings() {
    let mut patch = patches_kind("title", "Blob");
    patch.expected_error =
        Some("@pieces is required on a Blob field. Field: Recording.title".into());
    TestCase::from_actions(vec![
        add(recording(Some((64, 128, 512)))),
        patch.into(),
        lists_kind("Recording", "title", 11),
        lists_pieces("Recording", "audio", pieces(64, 128, 512)),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_patch_may_not_turn_a_blob_with_settings_into_a_string() {
    let mut patch = patches_kind("audio", "String");
    patch.expected_error =
        Some("@pieces is only allowed on a Blob field. Field: Recording.audio".into());
    TestCase::from_actions(vec![
        add(recording(Some((64, 128, 512)))),
        patch.into(),
        lists_kind("Recording", "audio", 13),
        lists_pieces("Recording", "audio", pieces(64, 128, 512)),
    ])
    .execute();
}
