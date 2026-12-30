use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-http";
const ANCHOR: &str = "crates/surfaces/http/src/router/routes.rs normalize_json_content_type, create_router_with_state_and_body_limits";
const CASES: &str = "crates/surfaces/http/tests/integration/json_media_space.rs json_parameters_accept_separator_whitespace, other_media_and_broken_subtypes_do_not_execute";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HttpJsonSpace",
        name: "separators / keep_parameters / reject",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "HttpJsonSpace.separators / HttpJsonSpace.keep_parameters / HttpJsonSpace.reject",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "HttpJsonSpace",
        name: "INV_Media",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_HttpJsonSpace_{Green,Red_Strict,Red_Repair,Red_Rewrite}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
