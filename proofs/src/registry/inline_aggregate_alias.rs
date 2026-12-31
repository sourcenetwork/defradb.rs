use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const INPUTS: &str = "crates/engine/query/src/document/mapping.rs DocumentMapping::render_aggregate_input, DocumentMapping::aggregate_input; crates/engine/query/src/planner/builder/scan_setup.rs Planner::build_scan_setup; crates/engine/query/src/runner/query/nested.rs QueryRunner::execute_nested_select_with_planner; crates/engine/query/src/runner/query/relation_aggregate.rs QueryRunner::compute_relation_aggregates";
const CASE: &str = "tools/integration-test/tests/testo/query/inline_array/aggregate_alias.rs array_sum_ignores_a_colliding_alias, an_aggregate_alias_does_not_replace_a_joined_array_input";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Aggregate input bindings",
        name: "The aggregate reads the array slot and cleanup preserves the marker",
        axis: Axis::Lean,
        anchor: INPUTS,
        model_ref: "InlineAggregateAlias.independent / keep_public",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Aggregate input bindings",
        name: "INV_Inputs — read the selected alias or the full join of each target and remove private keys",
        axis: Axis::Tla,
        anchor: "crates/engine/query/src/planner/joins/selection.rs build_selection_join_info; crates/engine/query/src/planner/joins/aggregate_joins.rs Planner::apply_aggregate_joins; crates/engine/query/src/planner/aggregates.rs Planner::add_aggregate_nodes; crates/engine/query/src/runner/query/relation_aggregate.rs QueryRunner::compute_relation_aggregates",
        model_ref: "MC_AggregateJoinInputs_{Green,Red_*}.cfg",
        tiers: &[Tier::Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_many/with_aggregate_inputs.rs the_count_reads_the_matching_selection_alias, both_targets_read_their_own_full_join",
    },
    Property {
        family: "Aggregate input bindings",
        name: "INV_Source",
        axis: Axis::Tla,
        anchor: INPUTS,
        model_ref: "MC_InlineAggregateAlias_{Green,Red_Collide,Red_First,Red_Lookup,Red_Leak,Red_Remove}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
