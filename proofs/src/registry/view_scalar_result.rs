use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/planner/view_builder.rs Planner::build_view_plan; crates/engine/query/src/plan/view.rs ViewNode::new, ViewNode::next, check_scalar; crates/engine/query/src/plan/lens_node.rs LensNode::lens_doc_to_doc";
const CASE: &str = "tools/integration-test/tests/testo/view/simple/projected_scalar.rs a_live_view_refuses_a_number_for_a_string, a_cached_view_refuses_a_number_for_a_string, the_transformed_value_and_nullable_result_are_checked_in_both_modes, an_alias_cannot_choose_which_lens_value_is_checked, a_source_kind_change_cannot_replace_the_last_good_cache";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Validate the projected scalar after the view transform",
        name: "Validate the projected scalar after the view transform",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "ViewScalarResult.mismatch / convert",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Validate the projected scalar after the view transform",
        name: "INV_Shape",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_ViewScalarResult_{Green,Red_*}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
