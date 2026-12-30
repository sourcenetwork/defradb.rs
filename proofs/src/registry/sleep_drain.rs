use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "edge";
const ANCHOR: &str = "crates/foundation/edge/src/handle.rs Edge::sleep, drain_gate";
const CASES: &str =
    "crates/foundation/edge/src/tests/shutdown.rs a_sleep_wakes_when_the_root_starts_draining";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "SleepDrain",
        name: "running / wake / budget",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "SleepDrain.running / SleepDrain.wake / SleepDrain.budget",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "SleepDrain",
        name: "INV_Sleep",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_SleepDrain_{Green,Red_Scope,Red_Miss,Red_Early,Red_Hide}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
