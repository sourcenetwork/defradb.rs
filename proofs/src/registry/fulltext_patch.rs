use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "schema";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Full-text index patch validation",
        name: "Preserved / CarryAllowed",
        axis: Tla,
        anchor: "crates/foundation/schema/src/definition_validation/update_validators.rs validate_indexes_not_modified",
        model_ref: "MC_FulltextPatch_{Green,Red_Size,Red_Field,Red_Settings}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/index/patch_fulltext.rs a_patch_cannot_rewrite_a_fulltext_index, a_patch_cannot_add_a_fulltext_index",
    },
    Property {
        family: "Full-text index patch validation",
        name: "preserved / carry_allowed",
        axis: Lean,
        anchor: "crates/foundation/schema/src/definition_validation/update_validators.rs validate_indexes_not_modified; crates/foundation/schema/src/field_rename.rs carried_fulltext",
        model_ref: "FulltextPatch (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/schema/tests/fulltext_patch.rs a_rename_carries_only_the_field_name",
    },
];
