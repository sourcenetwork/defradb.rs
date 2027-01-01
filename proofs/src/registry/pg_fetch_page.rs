use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const PLAN: &str = "crates/database/pg-compat/src/bridge/dml.rs fetch_limit, describe_target, describe_operand_fetch, translate_query; crates/database/pg-compat/src/bridge/set_ops.rs operands";
const CASE: &str =
    "tools/integration-test/tests/testo/pg_compat/fetch_page.rs fetch_bounds_the_ordered_rows";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Ordinary SQL FETCH windows",
        name: "Ordinary SQL FETCH windows",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "PgFetchPage.default_one / no_rows / length_bound / refused",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Ordinary SQL FETCH windows",
        name: "INV_Page",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_PgFetchPage_{Green,Red_Default,Red_Zero,Red_Two,Red_Bound,Red_Null,Red_None,Red_Offset,Red_Placeholder,Red_Describe,Red_Execute,Red_Ties,Red_Percent,Red_Invalid,Red_Limit,Red_Distinct,Red_Grouped,Red_Outer,Red_Join,Red_SkipLeft,Red_SkipRight,Red_NestedDescribe,Red_NestedExecute}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
