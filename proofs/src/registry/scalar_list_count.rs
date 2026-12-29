use super::{Axis::*, Property, Tier::*};

/// The crate that filters scalar lists and chooses index candidates.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Scalar list count",
        name: "length_counts_slots / absent_rejected / compares_slots / indexed_any: count all positions and retain sibling element tests",
        axis: Lean,
        anchor: "crates/engine/query/src/mapper/filter/eval/operators.rs eval_op, eval_conditions_on_value; crates/engine/query/src/mapper/filter/filter_impl.rs Filter::eval_conditions",
        model_ref: "ScalarListCount.lean",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/query/inline_array/with_filter_count.rs count_compares_the_length_of_a_scalar_list, indexed_count_includes_null_elements_but_not_null_lists",
    },
    Property {
        family: "Scalar list count",
        name: "INV_ExactAnswers: length is not a child field or an indexed element, and object properties remain searchable",
        axis: Tla,
        anchor: "crates/engine/query/src/mapper/filter/op.rs FilterOp::parse, value_operator, has_nested_fields; crates/engine/query/src/mapper/filter/json_match.rs Filter::matches_json_object_at_depth; crates/engine/query/src/mapper/filter/eval/operators.rs eval_op; crates/engine/query/src/planner/index_selection/types.rs FieldCondition::parse_with_path",
        model_ref: "MC_ScalarListCount_{Green,Red_Relation,Red_DropNull,Red_NullIsEmpty,Red_Index,Red_LoseAny,Red_Objects,Red_Aggregate}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/mapper/filter/filter_tests.rs scalar_list_count_preserves_object_properties, aggregate_count_distinguishes_properties_from_lengths; tools/integration-test/tests/testo/query/inline_array/with_filter_count.rs count_compares_the_length_of_a_scalar_list, indexed_count_includes_null_elements_but_not_null_lists, relation_aggregate_reads_the_count_property",
    },
];
