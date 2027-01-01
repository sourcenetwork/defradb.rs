use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query, schema";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View query arguments",
        name: "args_round_trip / query_round_trip / plan_preserves_arguments / aggregate_window_sublist / relation_window_sublist",
        axis: Lean,
        anchor: "crates/engine/query/src/select_convert.rs select_to_go_json, target_json, order_json, filter_json, group_json; crates/engine/query/src/select_decode.rs select_from_go_json, requestable_from_json, target_from_json; crates/engine/query/src/planner/view_builder.rs child_mapping_from_fields; crates/engine/query/src/runner/query/relation_rows.rs limit_relations; crates/engine/query/src/runner/query/nested.rs apply_relation_limits; crates/engine/query/src/plan/aggregate/target_items.rs select_target_items, distinct_group_count; crates/foundation/schema/src/source.rs GoSelect, GoOrderBy, GoOrderCondition",
        model_ref: "ViewQueryArguments (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/view/query_arguments.rs view_top_level_arguments_are_stored_and_applied, view_nested_relation_arguments_are_stored_and_applied, view_aggregate_target_arguments_are_stored_and_applied, view_query_order_and_limit_reach_a_lens, view_relation_within_relation_keeps_its_nested_fields; crates/engine/query/src/select_decode_tests.rs every_clause_round_trips; crates/engine/query/tests/integration/stored_select.rs order_and_limit_are_stored_as_go_writes_them, an_aggregate_stores_every_clause_of_its_target, a_nested_selection_stores_its_clauses_and_aggregates",
    },
];
