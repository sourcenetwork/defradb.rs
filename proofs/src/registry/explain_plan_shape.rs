use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "integration-test";
const PLAN: &str = "tools/integration-test/src/scenario/matcher/explain.rs is_plan_node, trim_pattern, find_target, match_explain_graph, match_explain_scan";
const CASE: &str = "tools/integration-test/tests/testo/matchers.rs explain_preserves_cursor_and_all_docs_from_real_plans, explain_ignores_attributes_even_if_they_look_like_nodes, explain_scan_reads_the_cursor_source";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Scenario explain shape and scan traversal",
        name: "Scenario explain shape and scan traversal",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "ExplainPlanShape.keep_wrapper / scan_reachable / ignore_attribute",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Scenario explain shape and scan traversal",
        name: "INV_Shape",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_ExplainPlanShape_{Green,Red_Cursor,Red_Group,Red_Suffix,Red_Page,Red_Child,Red_Stop,Red_Count}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
