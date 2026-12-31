use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str =
    "crates/engine/query/src/plan/groupby/rendering.rs GroupByNode::compute_inline_aggregate";
const CASE: &str = "tools/integration-test/tests/testo/query/simple/with_group_target_filter.rs a_regrouped_sum_keeps_its_own_members, third_level_sums_keep_independent_filters, each_nested_reducer_filters_before_reading_its_field";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Nested aggregate target selection",
        name: "Nested aggregate target selection",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "SubgroupTargets.selected / partition",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Nested aggregate target selection",
        name: "INV_Targets",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_SubgroupTargets_{Green,Red_Second,Red_Third,Red_Leak,Red_Hidden}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
