use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query (#3866)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Pure functions over stored numbers; the Rust side is exercised by
        // the testo scenarios and unit tests tagged
        // defra.query.simple.aggregate.min-max-exact-int.
        family: "Aggregate extremum",
        name: "intFloat_exact / cmpNum_exact / offer_step / fold_some / extremum_exact / extremum_none / other_ignored / rounding_first_ties / render_exact / render_without_check_loses — the MIN and MAX accumulator compares an Int against a Float exactly and keeps a stored number unchanged, with no stored number beyond it; to_json shows that number unchanged",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/aggregate/extremum.rs compare_numbers, compare_integer_float, Extremum::offer_number, Extremum::to_json, float_is_exact, float_json",
        model_ref: "AggregateExtremum.intFloat_exact / cmpNum_exact / offer_step / fold_some / extremum_exact / extremum_none / other_ignored / rounding_first_ties / render_exact / render_without_check_loses",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_min_max_large_int.rs query_simple_with_min_and_max_of_large_scalar_int_succeeds, query_simple_with_top_level_min_and_max_of_large_int_succeeds, query_simple_with_filtered_min_and_max_of_large_int_succeeds, query_simple_with_group_min_and_max_of_large_int_succeeds, query_inline_int_array_with_min_and_max_of_large_int_succeeds, query_one_to_many_with_min_and_max_of_large_int_succeeds; crates/engine/query/tests/integration/aggregate_extremum.rs integers_that_round_to_the_same_float_compare_exactly, an_integer_compares_exactly_against_a_float, min_and_max_keep_large_integers_exactly, values_that_are_not_numbers_are_ignored, a_kept_integer_a_float_would_round_stays_an_integer",
    },
];
