use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "workers";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A thread blocked on a task keeps its own note that the task's bell
        // rang, takes it in the step that reads it and has the bell write it
        // before it hands over the park token, so a wake that lands while the poll
        // runs, and whose token the poll's own park spends, still makes the
        // thread poll again.
        family: "Worker block on wake",
        name: "PROP_BlockOnFinishes",
        axis: Tla,
        anchor: "crates/foundation/workers/src/completion.rs park_loop, Unpark, wake_by_ref",
        model_ref: "MC_BlockOnWake_{Green,Green_StrayToken,Red_TicketOnly,Red_WipeAfterPoll,Red_TicketBeforeNote}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/foundation/workers/src/completion.rs a_wake_taken_by_a_park_inside_the_poll_still_repolls, a_stray_park_token_does_not_make_the_loop_poll_again, a_wake_between_the_flag_swap_and_parking_is_not_lost",
    },
    Property {
        // A thread that finished its poll says so only for a done task.
        family: "Worker block on wake",
        name: "INV_FinishedMeansDone",
        axis: Tla,
        anchor: "crates/foundation/workers/src/completion.rs park_loop, Unpark, wake_by_ref",
        model_ref: "MC_BlockOnWake_Green{,_Deadline}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/foundation/workers/src/completion.rs a_result_sent_from_another_thread_reaches_a_blocked_waiter",
    },
    Property {
        // A thread given a deadline looks at the clock after every poll that
        // said "not yet", so a future that rings its own bell and never
        // finishes cannot keep the thread past it.
        family: "Worker block on wake",
        name: "PROP_DeadlineEnds",
        axis: Tla,
        anchor: "crates/foundation/workers/src/completion.rs park_loop, Unpark, wake_by_ref",
        model_ref: "MC_BlockOnWake_{Green_Deadline,Red_DeadlineOnlyBeforeSleep}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/foundation/workers/src/completion.rs a_future_that_wakes_itself_still_times_out",
    },
];
