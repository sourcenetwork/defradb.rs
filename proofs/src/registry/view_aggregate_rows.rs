use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/runner/query/select.rs QueryRunner::execute_select_attempt; crates/engine/query/src/runner/query/aggregate.rs QueryRunner::execute_top_level_aggregate_with_planner; crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info; crates/engine/query/src/planner/view_builder.rs Planner::build_view_plan; crates/engine/query/src/planner/cached_view_builder.rs Planner::build_cached_view_plan";
const CASE: &str = "tools/integration-test/tests/testo/view/simple/root_aggregates.rs a_live_view_reduces_its_projected_rows, a_cached_view_reduces_only_its_last_refresh, a_view_filter_can_read_a_field_outside_the_measure, an_empty_view_reduces_like_an_empty_collection, three_view_rows_agree_with_the_source";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Root aggregates consume the visible view rows",
        name: "Root aggregates consume the visible view rows",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "ViewAggregateRows.frozen / refreshed / narrowed",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Root aggregates consume the visible view rows",
        name: "INV_Rows",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_ViewAggregateRows_{Green,Red_Scan,Red_Fresh,Red_Stale,Red_Ignore,Red_Count,Red_Missing}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
