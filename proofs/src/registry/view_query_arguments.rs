use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query, schema";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View query arguments",
        name: "args_round_trip / query_round_trip / plan_preserves_arguments / aggregate_window_sublist / relation_window_sublist",
        axis: Lean,
        anchor: "crates/engine/query/src/select_convert.rs select_to_go_json, order_by_to_go_json, filter_to_go_json, group_by_to_go_json; crates/engine/query/src/planner/view_builder.rs select_from_go_json, apply_select_arguments, requestable_from_go_json, aggregate_target_from_go_json, child_mapping_from_fields; crates/engine/query/src/plan/view.rs ViewSourceLimitsNode, apply_relation_limit; crates/engine/query/src/plan/aggregate/target_items.rs select_target_items, distinct_group_count; crates/foundation/schema/src/source.rs GoSelect, GoOptionalOrderBy, GoOrderBy, GoOrderCondition",
        model_ref: "ViewQueryArguments (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/view/query_arguments.rs view_top_level_arguments_are_stored_and_applied, view_nested_relation_arguments_are_stored_and_applied, view_aggregate_target_arguments_are_stored_and_applied, view_query_order_and_limit_reach_a_lens, view_relation_within_relation_keeps_its_nested_fields; crates/engine/query/src/select_convert.rs select_arguments_round_trip_through_go_json, go_select_json_orders_order_condition_fields_like_go; crates/engine/query/src/planner/view_builder.rs stored_view_query_reconstructs_nested_arguments",
    },
];
