use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/corekv/errors.rs Error::from, Error::at_commit, Error::commit_outcome";
const CASES: &str =
    "crates/engine/storage/src/backends/regolith/transaction.rs a_callback_failure_keeps_its_name_and_latch_state";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CallbackRefusal",
        name: "identity / local_fault / latched",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "CallbackRefusal.identity / CallbackRefusal.local_fault / CallbackRefusal.latched",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CallbackRefusal",
        name: "INV_Refusal",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CallbackRefusal_{Green,Red_Name,Red_Flag,Red_Log,Red_Unknown,Red_Retry}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
