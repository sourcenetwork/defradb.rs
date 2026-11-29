use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CAR reply paging",
        name: "INV_PageBounded / INV_PageFromFrontier / INV_PagesBounded / INV_DoneComplete / LIVE_Completes",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/car.rs CarCollectOutcome::continuation_cids, encode_car_response_with_continuation, decode_car_continuation; crates/database/p2p/src/pinc/requests.rs car_request, block_sync; crates/database/p2p/src/iroh/endpoint_rpc.rs request_car_response, handle_block_sync; crates/database/p2p/src/sync/coordinator/event_handler/mod.rs",
        model_ref: "MC_CarReplyPages_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR reply paging",
        name: "page_size_le / pages_flatten / next_frontier",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/car.rs encode_car_response_with_continuation, decode_car_continuation; crates/database/p2p/src/pinc/requests.rs car_request, block_sync; crates/database/p2p/src/iroh/endpoint_rpc.rs request_car_response, handle_block_sync",
        model_ref: "CarReplyPages (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
