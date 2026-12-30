use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/pool/deadline.rs timeout_on / timeout";
const CASES: &str = "crates/foundation/workers/src/worker/tests.rs a_fired_timer_drops_work_without_polling_it_again / work_ready_on_the_second_poll_beats_a_pending_timer / initially_ready_work_wins_even_with_a_zero_timeout / a_stopped_timer_returns_the_worker_shutdown_error";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Worker timeout poll precedence",
        name: "first / fired / stopped / early",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "TimeoutOrder.first / TimeoutOrder.fired / TimeoutOrder.stopped / TimeoutOrder.early",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Worker timeout poll precedence",
        name: "INV_Order",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_TimeoutOrder_{Green,Red_First,Red_Repoll,Red_Cause,Red_Leak}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
