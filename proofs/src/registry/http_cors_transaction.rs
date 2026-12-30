use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-http";
const ANCHOR: &str = "crates/surfaces/http/src/server.rs build_cors_layer";
const CASES: &str = "crates/surfaces/http/tests/integration/transaction_preflight.rs configured_origin_can_request_the_transaction_header, preflight_keeps_origin_and_header_boundaries";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HttpCorsTransaction",
        name: "supported / unrelated / refused",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "HttpCorsTransaction.supported / HttpCorsTransaction.unrelated / HttpCorsTransaction.refused",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "HttpCorsTransaction",
        name: "INV_AdvertisedHeaders",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_HttpCorsTransaction_{Green,Red_Origin,Red_Method,Red_Omit,Red_Echo}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
