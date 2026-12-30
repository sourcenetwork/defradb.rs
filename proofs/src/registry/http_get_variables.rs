use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-http";
const ANCHOR: &str = "crates/surfaces/http/src/handlers/graphql/query.rs graphql_get";
const CASES: &str = "crates/surfaces/http/tests/integration/graphql_get_variables.rs empty_variables_mean_no_bindings, malformed_nonempty_variables_do_not_execute";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HttpGetVariables",
        name: "equivalent / populated / malformed",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "HttpGetVariables.equivalent / HttpGetVariables.populated / HttpGetVariables.malformed",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "HttpGetVariables",
        name: "INV_Bindings",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_HttpGetVariables_{Green,Red_Decode,Red_Erase,Red_Trim}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
