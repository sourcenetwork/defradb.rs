use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/worker/timers.rs sleep, Sleep::poll; crates/foundation/workers/src/worker/mod.rs deadline_ticks; crates/foundation/workers/src/pool/deadline.rs delay_on";
const CASES: &str = "crates/foundation/workers/src/worker/tests.rs fractional_sleeps_wait_for_the_first_whole_clock_tick; crates/foundation/workers/src/pool/tests.rs time_queued_before_timer_dispatch_counts_against_the_limit";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Worker sleeps round up to whole clock ticks",
        name: "covers / first / bounded",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "SleepTicks.covers / SleepTicks.first / SleepTicks.bounded",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Worker sleeps round up to whole clock ticks",
        name: "INV_Ticks",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_SleepTicks_{Green,Red_Floor,Red_Extra,Red_Wrap}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
