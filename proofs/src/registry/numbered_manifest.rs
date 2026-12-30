use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str =
    "crates/engine/storage/src/backends/regolith/foreign.rs refuse_foreign, numbered_manifest";
const CASES: &str = "crates/engine/storage/src/backends/regolith/foreign.rs numbered_manifest_directory_is_left_intact, a_lock_or_incomplete_pointer_does_not_identify_a_foreign_store";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "NumberedManifest",
        name: "coherent / missing / badger",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "NumberedManifest.coherent / NumberedManifest.missing / NumberedManifest.badger",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "NumberedManifest",
        name: "INV_Directory",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_NumberedManifest_{Green,Red_Placed,Red_Missing,Red_Lock,Red_Syntax,Red_Early,Red_Ignore}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
