use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str =
    "crates/foundation/workers/src/worker/shared.rs Admitted::drop, WorkerShared::shutdown";
const CASES: &str = "crates/foundation/workers/src/pool/batch.rs shutdown_drains_a_batch_job_still_held_by_the_submitter, cancelling_the_last_handoff_releases_room_and_wakes_shutdown";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "WorkerHandoff",
        name: "held / publish / cancel",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "WorkerHandoff.held / WorkerHandoff.publish / WorkerHandoff.cancel",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "WorkerHandoff",
        name: "INV_Handoff",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_WorkerHandoff_{Green,Red_Early,Red_Late,Red_Silent,Red_Cancel,Red_Leak,Red_Twice}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
