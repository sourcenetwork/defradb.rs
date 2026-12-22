use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Collection active version",
        name: "INV_OneActive / INV_OmittedAccepted / INV_CopyStored",
        axis: Tla,
        anchor: "crates/database/db/src/definition/patch/mod.rs DB::patch_collection_with_txn, explicitly_activated; crates/foundation/schema/src/definition_validation/update_validators.rs validate_single_version_active; crates/database/db/src/definition/patch/store.rs DB::store_new_version",
        model_ref: "MC_CollectionActiveVersion_{Green,Red_Omitted,Red_ExplicitInactive,Red_CopiedActivity,Red_ParentStaysActive}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/updates/inactive_branch.rs patching_an_inactive_version_without_is_active_keeps_the_selected_version_active, patching_an_inactive_version_with_explicit_inactivity_keeps_the_selected_version_active, copying_is_active_onto_an_inactive_version_stores_the_validated_activity",
    },
    Property {
        family: "Collection active version",
        name: "copy_and_move_count / seen_is_stored / omitted_inactive_parent / omitted_keeps_one_active",
        axis: Lean,
        anchor: "crates/database/db/src/definition/patch/mod.rs DB::patch_collection_with_txn, explicitly_activated; crates/foundation/schema/src/definition_validation/update_validators.rs validate_single_version_active; crates/database/db/src/definition/patch/store.rs DB::store_new_version",
        model_ref: "CollectionActiveVersion (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
