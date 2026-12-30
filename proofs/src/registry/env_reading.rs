use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/clock.rs EnvClock::new, now_micros";
const CASES: &str = "crates/foundation/workers/src/clock.rs an_env_clock_holds_its_last_reading_until_the_env_catches_up";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Worker clocks retain the highest environment reading",
        name: "monotone / pending / resume",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "EnvReading.monotone / EnvReading.pending / EnvReading.resume",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Worker clocks retain the highest environment reading",
        name: "INV_High",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_EnvReading_{Green,Red_Initial,Red_Zero,Red_Rewind,Red_Freeze,Red_Early}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
