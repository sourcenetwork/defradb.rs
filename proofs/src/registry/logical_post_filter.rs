use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/planner/joins/selection_join.rs Planner::apply_selection_relation_join; crates/engine/query/src/planner/joins/child_mapping.rs retain_root_filter_inputs";
const CASE: &str = "tools/integration-test/tests/testo/query/one_to_many/with_root_filter_projection.rs negation_tests_all_posts_before_projection, conjunction_keeps_unselected_titles_for_matching, disjunction_keeps_unselected_titles_for_matching";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "One-hop root filters precede projection",
        name: "One-hop root filters precede projection",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "LogicalPostFilter.membership / mixed / absent",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "One-hop root filters precede projection",
        name: "INV_Leaves",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_LogicalPostFilter_{Green,Red_not,Red_and,Red_or,Red_DeepOnly,Red_PerPost,Red_Push,Red_Leak,Red_Shadow}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
