use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-http";
const ANCHOR: &str =
    "crates/surfaces/http/src/handlers/graphql/query.rs wants_sse, graphql_transactional";
const CASES: &str = "crates/surfaces/http/tests/integration/graphql_sse_recovery.rs subscriptions_accept_positive_sse_across_field_lines, subscriptions_refuse_zero_quality_and_lookalikes, a_read_does_not_switch_to_sse";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HttpSseAccept",
        name: "regroup / excluded / ordinary",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "HttpSseAccept.regroup / HttpSseAccept.excluded / HttpSseAccept.ordinary",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "HttpSseAccept",
        name: "INV_Transport",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_HttpSseAccept_{Green,Red_First,Red_Weight,Red_Substring,Red_Ordinary}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
