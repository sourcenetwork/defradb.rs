use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLANS: &str = "crates/engine/query/src/planner/view_builder.rs Planner::build_view_mapping, Planner::build_view_plan; crates/engine/query/src/planner/cached_view_builder.rs Planner::build_cached_view_plan; crates/engine/query/src/runner/query/relation_aggregate.rs QueryRunner::compute_relation_aggregates";
const CASES: &str = "tools/integration-test/tests/testo/view/one_to_many/read_count.rs count_live_children, count_cached_children";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View relation counts",
        name: "Counting a relation is independent of selecting its children",
        axis: Axis::Lean,
        anchor: PLANS,
        model_ref: "ViewRelationCount.count_independent / no_leak",
        tiers: &[Tier::Behavioral],
        bound_by: CASES,
    },
    Property {
        family: "View relation counts",
        name: "INV_Projection",
        axis: Axis::Tla,
        anchor: PLANS,
        model_ref: "MC_ViewRelationCount_{Green,Red_SkipLive,Red_SkipCache,Red_Alias,Red_Leak}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASES,
    },
];
