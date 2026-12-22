use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Aggregate membership",
        name: "INV_Membership / INV_Error — exact membership, null negation and operand errors",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/query/relation_aggregate.rs evaluate_alias_condition, QueryRunner::compute_relation_aggregates",
        model_ref: "MC_AggregateMembership_{Green,Red_Ignored,Red_Rounded,Red_Swallowed}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_many/with_max.rs query_one_to_many_with_max_alias_in_filter_matches_number_and_skips_empty_relation",
    },
    Property {
        family: "Aggregate membership",
        name: "listed_matches / absent_null_matches_negation / malformed_is_error / invalid_before_rows",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/query/relation_aggregate.rs validate_alias_condition, evaluate_alias_condition",
        model_ref: "AggregateMembership.listed_matches / absent_null_matches_negation / malformed_is_error / invalid_before_rows",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_many/with_max.rs query_one_to_many_with_max_alias_in_filter_matches_number_and_skips_empty_relation",
    },
];
