use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "workers";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // A worker's turn polls ready tasks until `run_batch` polls or until a
    // poll starts `turn_slice` after the turn's first poll, then serves its
    // inbox and timers again. A task that yields often never keeps a job
    // sent to its worker waiting longer than a slice and two polls; every
    // turn with a ready task polls at least once, and no turn stops before
    // its own slice is spent.
    family: "Worker turn slice",
    name: "INV_InboxWaitBounded / INV_TurnPollsOne / INV_TurnUsesItsSlice / INV_RunBatch: a job waits at most a slice and two polls, every turn with a ready task polls, no turn ends before its own slice, no turn runs past run_batch",
    axis: Tla,
    anchor: "crates/foundation/workers/src/worker/run.rs Worker::turn; crates/foundation/workers/src/worker/local.rs Local::poll; crates/foundation/workers/src/config/mod.rs Config::turn_slice",
    model_ref: "MC_WorkerTurn_{Green,Green_ZeroSlice,Red_NoSliceBreak,Red_BreakBeforePoll,Red_StaleStart,Red_NoRunBatch}.cfg",
    tiers: &[Boundary],
    bound_by: "",
}];
