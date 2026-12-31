use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "workers";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Worker choice for unbound work",
    name: "in_candidates / not_stuck / never_behind_more / busy_is_left / stopped_is_left / free_is_kept",
    axis: Lean,
    anchor: "crates/foundation/workers/src/pool/routing.rs PoolShared::least_loaded, PoolShared::lighter_of_two; crates/foundation/workers/src/worker/shared.rs WorkerShared::free; crates/foundation/workers/src/worker/heartbeat.rs Heartbeat::in_task",
    model_ref: "WorkerRoute (lake build)",
    tiers: &[Boundary],
    bound_by: "crates/foundation/workers/src/pool/tests.rs a_caller_goes_back_to_its_last_worker_while_that_one_is_free, a_caller_leaves_its_last_worker_when_it_is_not_free",
}];
