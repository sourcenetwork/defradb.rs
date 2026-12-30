use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/pool/routing.rs PoolShared::wait_for_room, PoolShared::admit_anywhere";
const CASES: &str = "crates/foundation/workers/src/pool/tests.rs unbound_waits_use_the_worker_that_frees_room, batch_waits_use_the_worker_that_frees_room, bound_and_cancelled_waits_do_not_take_peer_room, a_byte_limited_wait_neither_holds_items_nor_outlives_shutdown, recovering_with_room_wakes_an_unbound_waiter, shutdown_wakes_a_batch_after_it_hands_over_earlier_jobs";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "EligibleRoom",
        name: "full / peer / bound / single",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "EligibleRoom.full / EligibleRoom.peer / EligibleRoom.bound / EligibleRoom.single",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "EligibleRoom",
        name: "INV_Room",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_EligibleRoom_{Green,Red_Pin,Red_Batch,Red_Reserve,Red_Leak,Red_Steal,Red_Twice,Red_Recover,Red_Silent,Red_Late}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
