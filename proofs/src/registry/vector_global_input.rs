use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info; crates/engine/query/src/planner/builder/groupby.rs is_global_aggregate, Planner::apply_groupby_ordering_limit";
const CASE: &str = "tools/integration-test/tests/testo/query/simple/with_similarity_global_aggregate.rs a_page_limits_global_results_not_their_inputs";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Whole input for global aggregates",
        name: "Whole input for global aggregates",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "VectorGlobalInput.aggregates / nearest / truncated_total",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Whole input for global aggregates",
        name: "INV_Input",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_VectorGlobalInput_{Green,Red_Single,Red_Shared,Red_LosePage}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
