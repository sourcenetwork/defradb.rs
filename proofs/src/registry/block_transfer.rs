use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "bitswap, p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Block transfer",
        name: "INV_Size / INV_Frame / INV_Complete / INV_Cid / INV_Solicited",
        axis: Tla,
        anchor: "crates/building-blocks/bitswap/src/chunked.rs read; crates/database/p2p/src/sync/car/chunked.rs Reader::received, check_single_block; crates/database/p2p/src/sync/coordinator/event_handler/car.rs handle_car_fetch_response",
        model_ref: "MC_BlockTransfer_{Green,Red_Size,Red_Frame,Red_Complete,Red_Cid,Red_Wanted}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Block transfer",
        name: "split_rejoins / every_piece_fits / append_bounded",
        axis: Lean,
        anchor: "crates/building-blocks/bitswap/src/chunked.rs write, read; crates/database/p2p/src/sync/car/chunked.rs encode, Reader::received",
        model_ref: "BlockTransfer.lean",
        tiers: &[Boundary],
        bound_by: "",
    },
];
