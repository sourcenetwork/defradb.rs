use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "edge";
const ANCHOR: &str =
    "crates/foundation/edge/src/platform/native.rs Rt::blocking, JoinHandle::is_finished";
const CASES: &str =
    "crates/foundation/edge/src/tests/spawn.rs abort_does_not_finish_a_running_blocking_job";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "BlockingCompletion",
        name: "running / disposed / terminal",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "BlockingCompletion.running / BlockingCompletion.disposed / BlockingCompletion.terminal",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "BlockingCompletion",
        name: "INV_Finished",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_BlockingCompletion_{Green,Red_Early,Red_Join,Red_Twice,Red_Stale,Red_Success}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
