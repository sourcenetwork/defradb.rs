use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Selection collection",
        name: "ExpandedOnce / ParentFields / CycleBeforeCache / SemanticWidth / ZeroUnlimited / FirstError",
        axis: Tla,
        anchor: "crates/engine/query/src/query_parse/selection_collection.rs SelectionCollector::collect, parse_selection_set; crates/engine/query/src/query_parse/parser.rs push_unique; crates/engine/query/src/query_parse/limits.rs validate_select_limits_with",
        model_ref: "MC_SelectionCollection_*.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/query_parse/operation_routing_tests.rs nested_diamond_visits_each_body_once_per_parent, nested_aliases_have_independent_collectors, nested_limits_count_semantic_fields_and_keep_zero_unlimited, nested_collection_preserves_first_parse_error, nested_cycle_is_checked_before_a_cached_spread; tools/integration-test/tests/testo/query/operation_routing.rs nested_fragments_keep_each_aliased_parent",
    },
    Property {
        family: "Selection collection",
        name: "SelectionCollection.same_parent_idempotent / other_parent_stays_fresh / duplicate_field_unchanged / zero_unlimited / duplicate_preserves_width / earlier_error_wins",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/selection_collection.rs SelectionCollector::collect, parse_selection_set; crates/engine/query/src/query_parse/parser.rs push_unique; crates/engine/query/src/query_parse/limits.rs validate_select_limits_with",
        model_ref: "SelectionCollection (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/query_parse/operation_routing_tests.rs nested_diamond_visits_each_body_once_per_parent, nested_aliases_have_independent_collectors, nested_limits_count_semantic_fields_and_keep_zero_unlimited, nested_collection_preserves_first_parse_error, nested_cycle_is_checked_before_a_cached_spread; tools/integration-test/tests/testo/query/operation_routing.rs nested_fragments_keep_each_aliased_parent",
    },
];
