use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "workers";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Deadline timer",
    name: "same_answer / ready_needs_no_timer / no_wait_without_a_limit: a wait whose timer is set only once it has to wait answers as one whose timer is set first",
    axis: Lean,
    anchor: "crates/foundation/workers/src/pool/deadline.rs timeout_on",
    model_ref: "DeadlineTimer (lake build)",
    tiers: &[Boundary],
    bound_by: "crates/foundation/workers/tests/deadline_owner.rs only_a_future_that_waits_sets_a_timer; crates/engine/query/src/runner/variable_check_provider_tests.rs a_preparation_that_waits_sets_its_deadline_on_the_nodes_pool",
}];
