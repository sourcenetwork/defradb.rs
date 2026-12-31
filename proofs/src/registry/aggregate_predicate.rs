use super::{Axis::*, Property, Tier::*};

/// The crate that plans and evaluates aggregate predicates.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Aggregate predicate",
        name: "WaitForJoin / ObjectAnswer / ArrayAnswer / NullIgnored / ErrorReported / AveragePage — match joined fields after the join, report evaluation errors and exclude null scores before paging an average",
        axis: Tla,
        anchor: "crates/engine/query/src/planner/joins/aggregate_joins.rs Planner::apply_aggregate_joins; crates/engine/query/src/mapper/filter/json_match.rs Filter::matches_json_object_at_depth, Filter::matches_scalar_value_at_depth; crates/engine/query/src/plan/aggregate/target_items.rs select_target_items; crates/engine/query/src/runner/query/relation_aggregate.rs compute_relation_aggregates",
        model_ref: "AggregatePredicate_{Green,Red_*}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_many/with_logical_aggregate_filters.rs; crates/engine/query/src/plan/aggregate/target_items.rs aggregate_predicate_error_is_not_an_empty_selection",
    },
    Property {
        family: "Aggregate predicate",
        name: "wrappers / error_stays_error / joined / wrong_dispatch — logical wrappers keep each comparison on the same target and distinguish errors from nonmatches",
        axis: Lean,
        anchor: "crates/engine/query/src/mapper/filter/json_match.rs Filter::matches_json_object_at_depth, Filter::matches_scalar_value_at_depth; crates/engine/query/src/plan/aggregate/target_items.rs select_target_items",
        model_ref: "AggregatePredicate.wrappers / error_stays_error / joined / wrong_dispatch",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_many/with_logical_aggregate_filters.rs; crates/engine/query/src/plan/aggregate/target_items.rs aggregate_predicate_error_is_not_an_empty_selection",
    },
];
