use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/pool/start.rs run_worker, CloseOnExit";
const CASES: &str = "crates/foundation/workers/src/pool/hook_tests.rs hook_loss_closes_admission";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "WorkerHookLoss",
        name: "healthy / stopped / exited",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "WorkerHookLoss.healthy / WorkerHookLoss.stopped / WorkerHookLoss.exited",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "WorkerHookLoss",
        name: "INV_Admission",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_WorkerHookLoss_{Green,Red_Open,Red_Orphan,Red_Ignore,Red_Healthy}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
