use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "edge";
const ANCHOR: &str = "crates/foundation/edge/src/platform/native.rs Rt::blocking, BlockingJob::run, own";
const CASES: &str = "crates/foundation/edge/src/tests/shutdown.rs shutdown_waits_for_a_blocking_job_released_during_stop, shutdown_returns_with_a_blocking_job_still_running_after_stop_grace";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "BlockingGrace",
        name: "within / expires / spent",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "BlockingGrace.within / BlockingGrace.expires / BlockingGrace.spent",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "BlockingGrace",
        name: "INV_Grace",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_BlockingGrace_{Green,Red_Late,Red_Skip,Red_Hang,Red_Reset,Red_Rewrite}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
