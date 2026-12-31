use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "workers";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Deadline timer",
        name: "same_answer / ready_needs_no_timer / no_wait_without_a_limit: a wait whose timer is set only once it has to wait answers as one whose timer is set first",
        axis: Lean,
        anchor: "crates/foundation/workers/src/pool/deadline.rs timeout_on, Place::reserve",
        model_ref: "DeadlineTimer (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/workers/tests/deadline_owner.rs only_a_future_that_waits_sets_a_timer; crates/foundation/workers/src/pool/datapath_tests.rs a_limit_counts_the_future_s_first_poll; crates/engine/query/src/runner/variable_check_provider_tests.rs a_preparation_that_waits_sets_its_deadline_on_the_nodes_pool",
    },
    Property {
        family: "Deadline timer",
        name: "LIVE_EveryWaitEnds / LIVE_NoPlaceLost / INV_JobsLeaveRoom / INV_Bounded: on one worker, a wait ends at its limit even when the work it waits for would fill it, and its timer's place is given back",
        axis: Tla,
        anchor: "crates/foundation/workers/src/pool/deadline.rs timeout_on, Place::reserve, Place::timer; crates/foundation/workers/src/pool/mod.rs Pool::admit_blocking",
        model_ref: "MC_DeadlineRoom_{Green,Green_OnePlace,Red_PlaceLast,Red_KeepsPlace}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/foundation/workers/src/pool/datapath_tests.rs a_deadline_ends_a_wait_for_work_that_fills_its_pool, met_deadlines_off_the_pool_give_their_places_back",
    },
];
