use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/placement/reserve.rs reserve, shared";
const CASES: &str =
    "crates/foundation/workers/src/placement/reserve.rs sharing_workers_never_takes_the_edge_cores";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "EdgeReservation",
        name: "exclusive / shared / released",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "EdgeReservation.exclusive / EdgeReservation.shared / EdgeReservation.released",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "EdgeReservation",
        name: "INV_Reservation",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_EdgeReservation_{Green,Red_Worker,Red_Spare,Red_Race,Red_Share,Red_Leak}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
