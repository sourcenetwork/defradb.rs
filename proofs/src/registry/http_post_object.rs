use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-http";
const ANCHOR: &str = "crates/surfaces/http/src/handlers/graphql/query.rs TransactionalQueryRequest, graphql_transactional";
const CASES: &str = "crates/surfaces/http/tests/integration/graphql_post_object.rs positional_or_duplicate_graphql_fields_are_rejected, named_graphql_fields_can_contain_lists";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HttpPostObject",
        name: "positional / duplicate / nested",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "HttpPostObject.positional / HttpPostObject.duplicate / HttpPostObject.nested",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "HttpPostObject",
        name: "INV_Envelope",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_HttpPostObject_{Green,Red_Slots,Red_Collapse,Red_Recursive}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
