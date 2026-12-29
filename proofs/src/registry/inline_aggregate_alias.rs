use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const INPUTS: &str = "crates/engine/query/src/document/mapping.rs DocumentMapping::render_aggregate_input, DocumentMapping::aggregate_input; crates/engine/query/src/planner/builder/scan_setup.rs Planner::build_scan_setup; crates/engine/query/src/runner/query/nested.rs QueryRunner::execute_nested_select_with_planner; crates/engine/query/src/runner/query/relation_aggregate.rs QueryRunner::compute_relation_aggregates";
const CASE: &str = "tools/integration-test/tests/testo/query/inline_array/aggregate_alias.rs array_sum_ignores_a_colliding_alias, an_aggregate_alias_does_not_replace_a_joined_array_input";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Inline aggregate aliases",
        name: "The aggregate reads the array slot and cleanup preserves the marker",
        axis: Axis::Lean,
        anchor: INPUTS,
        model_ref: "InlineAggregateAlias.independent / keep_public",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Inline aggregate aliases",
        name: "INV_Source",
        axis: Axis::Tla,
        anchor: INPUTS,
        model_ref: "MC_InlineAggregateAlias_{Green,Red_Collide,Red_First,Red_Lookup,Red_Leak,Red_Remove}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
