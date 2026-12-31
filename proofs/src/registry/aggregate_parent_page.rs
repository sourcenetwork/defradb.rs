use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

const ANCHOR: &str = "crates/engine/query/src/runner/query/nested.rs QueryRunner::execute_nested_select_with_planner, apply_parent_page, order_parents; \
    crates/engine/query/src/runner/query/relation_aggregate.rs aggregate_alias_filter, aggregate_order, QueryRunner::compute_relation_aggregates";
const TESTS: &str = "tools/integration-test/tests/testo/query/one_to_many/aggregate_parent_page.rs pages_count_matching_parents, pages_follow_aggregate_order, mixed_order_keeps_publisher_before_count, paging_preserves_alias_validation";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Aggregate parent page",
        name: "PlanOwnsPage / AllCandidates / DrainFits / FirstMatch / ExactPage — only a deferred aggregate filter moves the parent page after filtering and ordering",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_AggregateParentPage_{Green,Red_*}.cfg",
        tiers: &[Behavioral],
        bound_by: TESTS,
    },
    Property {
        family: "Aggregate parent page",
        name: "trim_exact / filtered_page / planner_page — truncating and draining the ordered matches returns the requested slice exactly once",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "AggregateParentPage.trim_exact / filtered_page / planner_page",
        tiers: &[Contract],
        bound_by: TESTS,
    },
];
