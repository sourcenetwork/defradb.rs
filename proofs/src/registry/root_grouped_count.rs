use super::{Axis::*, Property, Tier::*};

/// The query runner chooses the source of each group key.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Root grouped count",
        name: "ReverseCount / StoredCount — count distinct readable reverse IDs, a shared null and stored links after filtering",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/query/select.rs QueryRunner::execute_select_attempt; crates/engine/query/src/runner/query/aggregate.rs QueryRunner::execute_top_level_aggregate_with_planner, distinct_group_count; crates/engine/query/src/planner/joins/secondary_id.rs Planner::apply_secondary_id_joins",
        model_ref: "RootGroupedCount_{Green,Red_*}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_one/root_grouped_count.rs; tools/integration-test/tests/testo/query/one_to_one/with_filter_nested_secondary_relation_id.rs hidden_publisher_and_missing_publisher_share_a_group",
    },
    Property {
        family: "Root grouped count",
        name: "projected / primary / hidden — both reverse spellings count the visible projection and stored links need no lookup",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/query/select.rs QueryRunner::execute_select_attempt; crates/engine/query/src/runner/query/aggregate.rs QueryRunner::execute_top_level_aggregate_with_planner, distinct_group_count",
        model_ref: "RootGroupedCount.projected / primary / hidden",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_one/root_grouped_count.rs; tools/integration-test/tests/testo/query/one_to_one/with_filter_nested_secondary_relation_id.rs hidden_publisher_and_missing_publisher_share_a_group",
    },
];
