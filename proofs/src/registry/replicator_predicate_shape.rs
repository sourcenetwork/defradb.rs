use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-p2p-adapter";
const ANCHOR: &str = "crates/surfaces/p2p-adapter/src/lib.rs p2p_filter_to_http";
const CASES: &str = "crates/surfaces/p2p-adapter/src/manage/serve.rs replicator_listing_keeps_sibling_operators, a_single_equality_keeps_the_legacy_shape";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ReplicatorPredicateShape",
        name: "round_trip / compatible",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ReplicatorPredicateShape.round_trip / ReplicatorPredicateShape.compatible",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ReplicatorPredicateShape",
        name: "INV_Listing",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_ReplicatorPredicateShape_{Green,Red_Sibling,Red_Field,Red_Order,Red_Compat}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
