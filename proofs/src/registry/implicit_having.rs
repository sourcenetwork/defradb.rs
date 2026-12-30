use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/dml.rs translate_query; crates/database/pg-compat/src/bridge/aggregate.rs translate_aggregate, projection_aggregate, translate_having; crates/database/pg-compat/src/bridge/mod.rs SqlStatement; crates/database/pg-compat/src/handler/execute.rs execute_sql; crates/database/pg-compat/src/handler/query_aggregate.rs handle_aggregate, encode_aggregate_response, HavingValues, aggregate_value, evaluate_having";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat.rs having_filters_the_implicit_group_without_losing_columns";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ImplicitHaving",
        name: "header / above / empty",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ImplicitHaving.header / ImplicitHaving.above / ImplicitHaving.empty",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ImplicitHaving",
        name: "INV_Group",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_ImplicitHaving_{Green,Red_Where,Red_Equal,Red_Skip,Red_Empty,Red_Header}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
