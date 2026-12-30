use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/completion.rs wait_timeout / block_on_timeout / park_loop / crates/foundation/workers/src/pool/mod.rs wait_for_stop / shutdown_blocking";
const CASES: &str = "crates/foundation/workers/src/completion.rs a_ready_future_returns_its_value_with_an_unrepresentable_deadline / a_sent_completion_returns_its_value_with_an_unrepresentable_deadline / a_timed_wait_gives_up_and_a_second_poll_says_consumed / a_future_that_wakes_itself_still_times_out / crates/foundation/workers/src/pool/tests.rs blocking_and_async_shutdown_drain_work_with_an_unrepresentable_deadline / shutdown_past_its_deadline_abandons_what_is_left / async_stop_past_its_deadline_abandons_what_is_left";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Native worker wait deadlines",
        name: "readyWins / overflow / finite",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "NativeWait.readyWins / NativeWait.overflow / NativeWait.finite",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Native worker wait deadlines",
        name: "INV_Wait",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_NativeWait_{Green,Red_Wrap,Red_Drop,Red_Panic,Red_Priority}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
