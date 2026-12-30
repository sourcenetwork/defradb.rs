use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/backends/regolith/mod.rs engine_failure";
const CASES: &str = "crates/engine/storage/src/backends/regolith/rewrite/copy.rs open_and_copy_keep_the_action_and_io_cause, a_mismatched_copy_is_not_an_io_failure";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "StoreOpenCause",
        name: "device / action / mismatch",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "StoreOpenCause.device / StoreOpenCause.action / StoreOpenCause.mismatch",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "StoreOpenCause",
        name: "INV_Cause",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_StoreOpenCause_{Green,Red_Action,Red_Code,Red_Erase,Red_Tally,Red_Guess}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
