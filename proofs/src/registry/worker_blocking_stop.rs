use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "workers";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The last blocking thread says "stopped" only once the queue is
        // empty and no submitter is still inside its admitted window, and a
        // submitter that stops waiting destroys its job inside that window,
        // so no job is left anywhere when every thread has stopped.
        family: "Worker blocking stop",
        name: "INV_NoJobLeftOnceStopped",
        axis: Tla,
        anchor: "crates/foundation/workers/src/pool/blocking.rs Blocking::spawn, Blocking::admit_slot, Blocking::push_admitted, Blocking::count_out, Blocking::stopped",
        model_ref: "MC_BlockingStop_{Green,Red_NoWaitForWindows,Red_GivingUpEndsWindowFirst}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/foundation/workers/src/pool/blocking.rs a_stopping_thread_waits_for_an_admitted_submitter, a_stopping_thread_waits_for_a_submitter_admitted_after_earlier_jobs_ran, a_submitter_that_stops_waiting_drops_its_job_inside_its_window",
    },
    Property {
        // A submitter that stops waiting for room ends its window, the
        // submitter that ends the last window wakes the stopping thread, and
        // only the thread that leaves last waits, so a closed pool always
        // stops.
        family: "Worker blocking stop",
        name: "PROP_StopEnds",
        axis: Tla,
        anchor: "crates/foundation/workers/src/pool/blocking.rs Blocking::spawn, Blocking::admit_slot, Blocking::push_admitted, Admitted, Blocking::admit_ended, Blocking::count_out",
        model_ref: "MC_BlockingStop_{Green,Red_GivingUpStaysCounted,Red_NoWake,Red_EveryThreadLooks}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/foundation/workers/src/pool/tests.rs a_submitter_that_stopped_waiting_for_room_does_not_hold_the_stop; crates/foundation/workers/src/pool/blocking.rs threads_stopping_together_count_out_after_the_admitted_submitter",
    },
];
