use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "document, query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Float JSON boundary",
        name: "INV_GroupedSumExactValue / INV_GroupedSumSignedRange / INV_RoundedIntMaxStaysSigned — top-level SUM uses the same whole-Float narrowing interval",
        axis: Tla,
        anchor: "crates/engine/query/src/sagax_bridge/exec.rs format_top_level_aggregate; crates/engine/query/src/plan/aggregate/sum.rs SumOp::sum_to_json",
        model_ref: "MC_GroupedSumJsonBoundary_{Green,Red_InclusiveUpperBound,Red_OmittingLowerBound,Red_IgnoringSourceKind}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/sagax_parity.rs top_level_sum_keeps_the_signed_boundary_in_both_executors; tools/integration-test/tests/testo/query/float_json_boundary.rs top_level_sum_signed_boundary, top_level_sum_signed_boundary_volcano",
    },
    Property {
        family: "Float JSON boundary",
        name: "upper_boundary / signed_range / rounded_int_max_stays_signed — top-level SUM preserves finite whole totals",
        axis: Lean,
        anchor: "crates/engine/query/src/sagax_bridge/exec.rs format_top_level_aggregate",
        model_ref: "GroupedSumJsonBoundary.upper_boundary / signed_range / rounded_int_max_stays_signed",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/sagax_parity.rs top_level_sum_keeps_the_signed_boundary_in_both_executors",
    },
    Property {
        family: "Float JSON boundary",
        name: "INV_ExactValue / INV_UnsignedBoundary / INV_SignedZero / INV_SignedRange",
        axis: Tla,
        anchor: "crates/building-blocks/document/src/encoding.rs float64_to_json; crates/building-blocks/document/src/encoding_cbor.rs cbor_value_to_json; crates/engine/query/src/json_convert.rs normal_value_to_json; crates/engine/query/src/sagax_bridge/lower.rs ColumnRender::Projection; crates/engine/query/src/sagax_bridge/exec.rs f64_to_defradb_json",
        model_ref: "MC_FloatJsonBoundary_{Green,Red_SaturatingCast,Red_UnsignedZero,Red_OmitLowerBound,Red_OmitUpperBound}.cfg",
        tiers: &[Behavioral],
        // Only the projection request in the native fixture binds this property.
        bound_by: "tools/integration-test/tests/testo/query/float_json_boundary.rs float_json_boundary_preserves_value_and_zero_sign; crates/building-blocks/document/tests/integration/encoding_tests.rs to_map_preserves_whole_float_boundaries_and_signed_zero, to_map_keeps_the_float_just_below_two_pow_63_an_integer, cbor_json_object_preserves_float_boundary_and_signed_zero; crates/engine/query/src/sagax_bridge/exec.rs streaming_float64_boundary_is_an_exact_json_integer",
    },
    Property {
        family: "Float JSON boundary",
        name: "signed_range / exact_boundary / signed_zero / outside_range / saturating_boundary_loses_value / casting_zero_loses_sign",
        axis: Lean,
        anchor: "crates/building-blocks/document/src/encoding.rs float64_to_json",
        model_ref: "FloatJsonBoundary (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Float JSON boundary",
        name: "INV_GroupedSumExactValue / INV_GroupedSumSignedRange / INV_VolcanoObservedFloatStaysFloat / INV_RoundedIntMaxStaysSigned",
        axis: Tla,
        anchor: "crates/engine/query/src/plan/aggregate/sum.rs SumOp::sum_to_json, SumOp::finalize, target_stores_floats_in, field_index_stores_floats; crates/engine/query/src/plan/aggregate/node.rs next, AggregateOp::init_accumulator_as; crates/engine/query/src/planner/aggregates.rs Planner::add_aggregate_nodes; crates/engine/query/src/runner/plan_aggregates.rs add_aggregate_nodes; crates/engine/query/src/planner/builder/groupby.rs apply_groupby_ordering_limit; crates/engine/query/src/plan/groupby/rendering.rs compute_inline_aggregate; crates/engine/query/src/sagax_bridge/lower.rs lower_group_by, ColumnRender::Aggregate; crates/engine/query/src/sagax_bridge/exec.rs f64_to_defradb_json",
        model_ref: "MC_GroupedSumJsonBoundary_{Green,Red_InclusiveUpperBound,Red_OmittingLowerBound,Red_IgnoringObservedFloat,Red_IgnoringSourceKind}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/tests/sagax_parity.rs sagax_grouped_sum_at_signed_boundary_matches_volcano; tools/integration-test/tests/testo/query/float_json_boundary.rs float_json_boundary_preserves_value_and_zero_sign, volcano_float_sum_can_return_to_the_signed_range",
    },
    Property {
        family: "Float JSON boundary",
        name: "signed_range / outside_range / upper_boundary / observed_float_stays_float / sagax_whole_ignores_observed_float / observed_positive_zero_tokens / rounded_int_max_stays_signed / inclusive_upper_bound_loses_value / omitting_lower_bound_loses_value / ignoring_observed_float_loses_volcano_spelling / ignoring_source_kind_loses_signed_max",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/aggregate/sum.rs SumOp::sum_to_json, SumOp::finalize; crates/engine/query/src/sagax_bridge/exec.rs f64_to_defradb_json",
        model_ref: "GroupedSumJsonBoundary (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
