use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/pool/deadline.rs delay_on; crates/foundation/workers/src/worker/timers.rs sleep_until and Sleep::poll";
const CASES: &str = "crates/foundation/workers/src/pool/tests.rs time_queued_before_timer_dispatch_counts_against_the_limit";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Queued timers keep the submission deadline",
        name: "remaining / expired / saturated",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "TimerDispatch.remaining / TimerDispatch.expired / TimerDispatch.saturated",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Queued timers keep the submission deadline",
        name: "INV_Dispatch",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_TimerDispatch_{Green,Red_Wrap,Red_WrongPool,Red_Local,Red_Inbox,Red_Strict}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
