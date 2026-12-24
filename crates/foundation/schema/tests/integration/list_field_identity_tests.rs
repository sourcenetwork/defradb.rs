//! A relation field's block commits to whether it holds a list, and a field
//! that holds none keeps the CID it had before blocks could say so
//! (`defra.view.sync.view_only.list_fields`, `FieldListFlag.lean`).

use schema::{generate_field_cid_with_priority, CType, FieldDescription, FieldKind};

/// The CIDs these fields had before field blocks carried `isArray`, taken
/// from the tree this change starts from.
const SINGLE_RELATION_CID: &str = "bafyreicgk3x2uazinseejwhnwbz7rejtuidefvgzfwk54pc65xe2xuymoa";
const SINGLE_SELF_RELATION_CID: &str =
    "bafyreigdrk5hn5iunsq46alaqqn3oho2mka7z26xq4xrnytu2ypfokycj4";

fn relation(is_array: bool) -> FieldDescription {
    FieldDescription::new(
        "2",
        "books",
        FieldKind::relation("bafyreibookview", is_array),
        CType::None,
    )
}

fn self_relation(is_array: bool) -> FieldDescription {
    FieldDescription::new(
        "3",
        "friend",
        FieldKind::SelfRef {
            relative_id: "1".into(),
            is_array,
        },
        CType::None,
    )
}

fn cid_of(field: &FieldDescription) -> String {
    generate_field_cid_with_priority(field, 1, false)
        .unwrap()
        .to_string()
}

#[test]
fn a_field_without_a_list_keeps_its_cid() {
    assert_eq!(cid_of(&relation(false)), SINGLE_RELATION_CID);
    assert_eq!(cid_of(&self_relation(false)), SINGLE_SELF_RELATION_CID);
}

#[test]
fn a_list_relation_is_another_definition() {
    assert_ne!(cid_of(&relation(true)), cid_of(&relation(false)));
    assert_ne!(cid_of(&self_relation(true)), cid_of(&self_relation(false)));
}
