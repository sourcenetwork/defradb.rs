use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Collection active version",
        name: "INV_OneActive",
        axis: Tla,
        anchor: "crates/database/db/src/definition/patch/store.rs DB::store_new_version",
        model_ref: "MC_CollectionActiveVersion_{Green,Red_Omitted,Red_ExplicitInactive}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/updates/inactive_branch.rs patching_an_inactive_version_without_is_active_keeps_the_selected_version_active, patching_an_inactive_version_with_explicit_inactivity_keeps_the_selected_version_active",
    },
];
