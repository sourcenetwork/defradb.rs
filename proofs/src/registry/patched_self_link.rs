use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const PLAN: &str = "crates/database/db/src/definition/patch/mod.rs self_kind, prepare_changed; crates/database/db/src/definition/patch/store.rs store_new_version";
const CASE: &str = "tools/integration-test/tests/testo/index/patch_self_relation.rs a_patched_mentor_is_unique_after_restart, a_patched_mentor_can_have_many_mentees";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "One-to-one self links added by patch",
        name: "One-to-one self links added by patch",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "PatchedSelfLink.patch / sibling / duplicate / many",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "One-to-one self links added by patch",
        name: "INV_Unique",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_PatchedSelfLink_{Green,Red_Old,Red_Sibling,Red_External,Red_Secondary,Red_Array,Red_Scalar,Red_Double,Red_Field,Red_Lose,Red_Bypass,Red_Stop}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
