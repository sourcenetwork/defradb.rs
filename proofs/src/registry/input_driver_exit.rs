use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "inputs";
const ANCHOR: &str =
    "crates/building-blocks/inputs/src/service.rs LaneDriveState::cancel, Inner::pump";
const CASES: &str = "crates/building-blocks/inputs/src/tests.rs last_driver_closes_queued_inputs, refused_sibling_preserves_queued_inputs";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "InputDriverExit",
        name: "last / survivor / idle",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "InputDriverExit.last / InputDriverExit.survivor / InputDriverExit.idle",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "InputDriverExit",
        name: "INV_Owner",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_InputDriverExit_{Green,Red_Leak,Red_Steal,Red_Batch,Red_Late,Red_Stale}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
