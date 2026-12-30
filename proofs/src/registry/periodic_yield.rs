use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/worker/timers.rs every / sleep";
const CASES: &str = "crates/foundation/workers/src/worker/tests.rs periodic_jobs_below_one_clock_tick_yield_between_runs / periodic_jobs_run_once_per_period";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Periodic worker handoff",
        name: "subTick / timed",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PeriodicYield.subTick / PeriodicYield.timed",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Periodic worker handoff",
        name: "INV_Turn",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PeriodicYield_{Green,Red_Skip,Red_Literal,Red_Extra}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
