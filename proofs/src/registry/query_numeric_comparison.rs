use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query";

// Native regressions tagged defra.query.numeric.exact_comparison and
// defra.query.numeric.empty_max_alias, plus the numeric branch unit tests.
const BINDINGS: &str = "crates/engine/query/src/mapper/filter/eval/operators.rs integers_above_two_pow_53_compare_exactly, float_equality_is_exact; \
    crates/engine/query/src/runner/query/relation_aggregate.rs adjacent_totals_order_exactly, a_relation_max_alias_compares_exactly, empty_max_alias_matches_no_numeric_range, max_alias_preserves_comparisons_to_null, empty_max_alias_sorts_before_one_ascending; \
    tools/integration-test/tests/testo/query/numeric_comparison.rs adjacent_large_ints_filter_and_sort_separately, an_empty_relation_max_is_not_zero";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Query numeric comparison",
        name: "ExactNumericComparison / NullMaxOrder / NullMaxRange / NullMaxEquality / ClausePrecedence — queries distinguish adjacent large integers, reject null MAX in numeric ranges, and use later sort keys only to break ties",
        axis: Tla,
        anchor: "crates/engine/query/src/mapper/filter/eval/operators.rs compare, eval_op; \
            crates/engine/query/src/plan/orderby.rs compare_non_null, compare_by_condition_static, compare_docs_static; \
            crates/engine/query/src/runner/query/relation_aggregate.rs order, same_value, matches_alias_condition, compute_relation_aggregates",
        model_ref: "MC_QueryNumericComparison_{Green,Red_RoundNumbers,Red_NullLast,Red_NullRangeMatches,Red_NullEqualsZero,Red_LaterClauseWins}.cfg",
        tiers: &[Behavioral],
        bound_by: BINDINGS,
    },
    Property {
        family: "Query numeric comparison",
        name: "number_branch_exact / scalar_order_exact / scalar_equality_exact / numeric_alias_exact / empty_max_alias / first_difference / adjacent_ints — numeric branches preserve exact order, null MAX sorts first but matches no numeric range, and the first differing sort clause wins",
        axis: Lean,
        anchor: "crates/engine/query/src/mapper/filter/eval/operators.rs compare, values_equal, eval_op; \
            crates/engine/query/src/plan/orderby.rs compare_non_null, compare_by_condition_static, compare_docs_static; \
            crates/engine/query/src/plan/groupby/node.rs compare_field_values; \
            crates/engine/query/src/plan/type_join/type_join_many/compare.rs compare_json_values; \
            crates/engine/query/src/runner/commits/grouping.rs compare_json_values; \
            crates/engine/query/src/runner/commits/nested_filter.rs numeric_order, check_filter_op; \
            crates/engine/query/src/runner/query/relation_aggregate.rs order, same_value, matches_alias_condition, compute_relation_aggregates",
        model_ref: "QueryNumericComparison.number_branch_exact / scalar_order_exact / scalar_equality_exact / numeric_alias_exact / empty_max_alias / first_difference / adjacent_ints",
        tiers: &[Contract],
        bound_by: BINDINGS,
    },
];
