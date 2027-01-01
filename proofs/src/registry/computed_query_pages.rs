use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Computed query pages",
        name: "INV_Index / INV_Average / INV_Explain",
        axis: Tla,
        anchor: "crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info; crates/engine/query/src/plan/aggregate/target_items.rs select_target_items; crates/engine/query/src/runner/explain/execute.rs",
        model_ref: "MC_ComputedPage_{Green,Red_Index,Red_Average,Red_Explain}.cfg",
        tiers: &[Behavioral, Boundary],
        bound_by: "tools/integration-test/tests/testo/issues/t_3516/relation.rs a_relation_filter_decides_on_a_policy_collections_computed_value, a_relation_aggregate_decides_on_a_policy_collections_computed_value, mutation_explain_counts_the_computed_filter_match",
    },
    Property {
        family: "Computed query pages",
        name: "rejected_prefix_preserves_page / null_preserves_average_page",
        axis: Lean,
        anchor: "crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info; crates/engine/query/src/plan/aggregate/target_items.rs select_target_items",
        model_ref: "QueryFunctionFields (lake build)",
        tiers: &[Behavioral, Boundary],
        bound_by: "tools/integration-test/tests/testo/issues/t_3516/relation.rs a_relation_filter_decides_on_a_policy_collections_computed_value, a_relation_aggregate_decides_on_a_policy_collections_computed_value, mutation_explain_counts_the_computed_filter_match",
    },
];
