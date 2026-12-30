use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "net";
const ANCHOR: &str = "crates/building-blocks/net/src/http/client.rs execute, default_headers";
const CASES: &str = "crates/building-blocks/net/tests/client.rs repeated_default_headers_preserve_order_and_request_precedence";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HttpHeaderDefaults",
        name: "all_values / override_list / independent",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "HttpHeaderDefaults.all_values / HttpHeaderDefaults.override_list / HttpHeaderDefaults.independent",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "HttpHeaderDefaults",
        name: "INV_Headers",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_HttpHeaderDefaults_{Green,Red_Drop,Red_Reverse,Red_Mix,Red_Skip}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
