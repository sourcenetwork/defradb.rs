use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Exact integer SUM",
        name: "render_int_sum / beyond_f64_integer_grid / early_i64_check_loses_cancellation — i64 inputs add in i128 and render the exact integer when the final sum fits i64 and no i128 prefix overflows",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/aggregate/sum.rs SumTotal::offer_as, SumTotal::offer_int, SumTotal::to_json",
        model_ref: "ExactSum.render_int_sum / beyond_f64_integer_grid / early_i64_check_loses_cancellation (lake build -R ExactSum)",
        tiers: &[Contract],
        bound_by: "crates/engine/query/src/plan/aggregate/sum.rs integer_totals_above_two_pow_53_are_exact, a_total_that_returns_to_the_integer_range_is_exact",
    },
    Property {
        // defra.query.sum.exact_integer: the native witness asserts the Int
        // child subtotals and outer totals, without crossing the i64 range.
        family: "Exact integer SUM",
        name: "render_nested_int_sum — Int child subtotals rendered as i64 feed an exact outer Int sum in the same range",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/groupby/rendering.rs GroupByNode::compute_inline_aggregate; crates/engine/query/src/plan/aggregate/sum.rs SumOp::accumulate_from_group, SumOp::finalize, SumTotal::to_json",
        model_ref: "ExactSum.render_nested_int_sum (lake build -R ExactSum)",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/exact_sum.rs nested_integer_sums_preserve_exact_totals",
    },
    Property {
        family: "Exact integer SUM",
        name: "INV_RenderedProducerPrecision — a nested SUM follows the arithmetic of the producer that wrote the consumed key, not a sibling, a shadowing alias, or integer-looking JSON",
        axis: Tla,
        anchor: "crates/engine/query/src/plan/aggregate/sum.rs target_stores_floats_in, field_index_stores_floats, SumTotal::offer_as; crates/engine/query/src/planner/aggregates.rs Planner::add_aggregate_nodes; crates/engine/query/src/planner/builder/groupby.rs Planner::apply_groupby_ordering_limit; crates/engine/query/src/plan/groupby/rendering.rs GroupByNode::build_group_array, GroupByNode::build_subgrouped_array, GroupByNode::build_nested_group_array, GroupByNode::compute_inline_aggregate",
        model_ref: "MC_ExactSumPrecision_{Green,Red_IgnoreOverwrite,Red_SkipEmptyClause,Red_UseNumberSpelling,Red_UseSelectionName,Red_UseSiblingAlias,Red_UseTargetAlias}.cfg",
        tiers: &[Contract],
        bound_by: "crates/engine/query/src/plan/aggregate/sum.rs a_group_sum_resolves_through_the_child_aggregate, inline_group_sum_uses_the_physical_field_precision, nested_group_precision_follows_the_render_key, a_float_target_cancels_whole_values_in_float; crates/engine/query/src/plan/groupby/rendering.rs nested_sum_uses_physical_float_precision_at_both_levels",
    },
    Property {
        // defra.query.sum.exact_integer: the same witness reads an aliased
        // Float64 subtotal whose whole JSON spelling does not carry its type.
        family: "Exact integer SUM",
        name: "INV_RenderedProducerPrecision — whole JSON subtotals from an aliased Float SUM still add as floats",
        axis: Tla,
        anchor: "crates/engine/query/src/plan/aggregate/sum.rs target_stores_floats_in, SumTotal::offer_as; crates/engine/query/src/plan/groupby/rendering.rs GroupByNode::compute_inline_aggregate",
        model_ref: "MC_ExactSumPrecision_{Green,Red_UseNumberSpelling}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/exact_sum.rs nested_integer_sums_preserve_exact_totals",
    },
    Property {
        family: "Exact integer SUM",
        name: "INV_TargetPrecisionBeforeOffers — a declared Float target makes every addition float, even if that target is empty and comes last",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/query/relation_aggregate.rs QueryRunner::compute_relation_aggregates; crates/engine/query/src/plan/aggregate/sum.rs SumTotal::offer, SumTotal::offer_int",
        model_ref: "MC_MixedSumPrecision_{Green,Red_ChooseWhileVisiting}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/exact_sum.rs mixed_sources_sum_in_floating_point_from_the_first_value; crates/engine/query/src/runner/query/relation_aggregate.rs mixed_sums_respect_declared_precision_even_without_float_values",
    },
    Property {
        family: "Exact integer SUM",
        name: "sum_with_float_target — the floating fold visits all operands in order when any target declares floats",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/query/relation_aggregate.rs QueryRunner::compute_relation_aggregates; crates/engine/query/src/plan/aggregate/sum.rs SumTotal::offer_int",
        model_ref: "ExactSum.sum_with_float_target (lake build -R ExactSum)",
        tiers: &[Contract],
        bound_by: "crates/engine/query/src/runner/query/relation_aggregate.rs mixed_sums_respect_declared_precision_even_without_float_values",
    },
];
