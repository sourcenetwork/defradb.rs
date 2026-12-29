use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

const RUNNER: &str = "crates/engine/query/src/runner/query/select.rs QueryRunner::execute_select_attempt; \
    crates/engine/query/src/runner/query/aggregate.rs QueryRunner::execute_top_level_aggregate_with_planner; \
    crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info; \
    crates/engine/query/src/planner/builder/scan_setup.rs Planner::build_scan_setup; \
    crates/engine/query/src/planner/joins/mod.rs Planner::apply_joins; \
    crates/engine/query/src/planner/joins/filter_only.rs Planner::apply_filter_only_joins; \
    crates/engine/query/src/planner/joins/sub_joins.rs Planner::apply_relation_sub_joins; \
    crates/engine/query/src/planner/builder/groupby.rs Planner::apply_groupby_ordering_limit";
const TESTS: &str = "tools/integration-test/tests/testo/query/aggregate_window.rs collection_windows, relation_filtered_windows, window_boundaries, invalid_windows, non_integer_page";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Aggregate window",
        name: "INV_Window / INV_Sum / INV_Selector — plain and joined aggregates reduce exactly the requested ranks and refuse a list-valued order",
        axis: Tla,
        anchor: RUNNER,
        model_ref: "MC_AggregateWindow_*.cfg",
        tiers: &[Behavioral],
        bound_by: TESTS,
    },
    Property {
        family: "Aggregate window",
        name: "route_exact / input_count — the chosen route preserves ordering, skips before capping and ignores a zero cap",
        axis: Lean,
        anchor: RUNNER,
        model_ref: "AggregateWindow.route_exact / input_count / page_not_full / skip_before_cap / filter_inversion / stale_order",
        tiers: &[Contract],
        bound_by: TESTS,
    },
];
