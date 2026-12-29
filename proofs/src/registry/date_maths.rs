use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query (#4892)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Pure functions over two moments and a unit; the Rust side is
        // exercised by the unit tests of date_maths.rs and the testo
        // scenarios tagged defra.query.date.duration.value.
        family: "Date maths",
        name: "total_is_difference / swap_negates / same_moment_is_zero / totals_add / a_day_of_seconds / unit_is_positive / day_is_24_hours / hour_is_60_minutes / minute_is_60_seconds / null_side_is_null / reversed_negates / units_scale — a duration is the exact difference of the two moments in nanoseconds over the nanoseconds of the unit, negated when from and to swap, null when either date is null, and a day is 24 hours",
        axis: Lean,
        anchor: "crates/engine/query/src/date_maths.rs duration, DurationUnit::nanoseconds",
        model_ref: "DateMaths.total_is_difference / swap_negates / same_moment_is_zero / totals_add / a_day_of_seconds / unit_is_positive / day_is_24_hours / hour_is_60_minutes / minute_is_60_seconds / null_side_is_null / reversed_negates / units_scale",
        tiers: &[Contract],
        bound_by: "crates/engine/query/src/date_maths.rs compares_instants_not_offsets, negative_when_to_is_earlier_and_fractions_count, null_side_is_none, full_range_does_not_overflow; tools/integration-test/tests/testo/query/simple/with_date_maths.rs a_duration_in_each_unit, a_duration_is_negative_when_to_is_earlier, a_duration_counts_fractions_of_a_second_and_offsets, a_duration_is_a_float_or_null",
    },
    Property {
        // The accumulator behind EARLIEST and LATEST; the Rust side is
        // exercised by the unit tests of date_maths.rs and the testo scenarios
        // tagged defra.query.date.earliest_latest.
        family: "Date maths",
        name: "null_ignored / beats_irrefl / beats_trans / beats_total / offer_inv / fold_inv / run_is_best / run_none_iff / order_does_not_matter / earliest_is_no_later / latest_is_no_earlier / equal_moments_keep_first_text — the EARLIEST and LATEST accumulator ignores what is not a date, keeps a date no other beats, gives the same answer in any order, and of equal moments keeps the text that sorts first",
        axis: Lean,
        anchor: "crates/engine/query/src/date_maths.rs DateExtremum::offer, DateExtremum::to_json",
        model_ref: "DateMaths.null_ignored / beats_irrefl / beats_trans / beats_total / offer_inv / fold_inv / run_is_best / run_none_iff / order_does_not_matter / earliest_is_no_later / latest_is_no_earlier / equal_moments_keep_first_text",
        tiers: &[Contract],
        bound_by: "crates/engine/query/src/date_maths.rs extremum_ties_on_the_text_that_sorts_first, compares_instants_not_offsets; tools/integration-test/tests/testo/query/simple/with_date_maths.rs the_earliest_and_latest_date_of_a_collection, the_earliest_and_latest_date_of_a_group_and_a_relation, equal_moments_written_differently_give_the_text_that_sorts_first, a_limit_counts_a_null_duration_as_a_document",
    },
];
