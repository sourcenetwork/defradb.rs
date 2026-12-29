use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const PLAN: &str = "crates/foundation/workers/src/pool/driven.rs Driver::turn; crates/foundation/workers/src/worker/run.rs Worker::rest; crates/foundation/workers/src/worker/signal.rs Signal::notify";
const CASE: &str = "crates/foundation/workers/src/pool/tests.rs a_submission_after_the_last_pop_does_not_need_a_second_wake, a_driven_pool_runs_on_the_callers_thread_when_woken, a_driven_pool_yields_after_one_productive_round";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Finish the driven idle check before yielding",
        name: "Finish the driven idle check before yielding",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "DrivenRest.lostWake / finishedStops / busyYields",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Finish the driven idle check before yielding",
        name: "INV_Wake",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_DrivenRest_{Green,Red_Lost,Red_Spin,Red_Drain,Red_Unarmed,Red_Double}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
