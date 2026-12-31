use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // graphql-go checks a literal filter's keys against its input type
        // and treats each variable as valid there; the variable's value is
        // checked by coercion.
        family: "Filter input validation",
        name: "literal_walk_skips_variable_positions / variable_value_never_matters: a literal's unknown-field errors never depend on what its variables hold",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/filter_shape/walk.rs literal, literal_fields; crates/engine/query/src/query_parse/filter_shape/mod.rs check; crates/engine/query/src/query_parse/validation.rs check_filter_shapes",
        model_ref: "FilterInputShape (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/tests/integration/filter_source.rs a_nested_variable_is_recorded_at_its_position; tools/integration-test/tests/testo/query/simple/with_filter_unknown.rs a_bad_literal_is_reported_before_its_variables, unknown_operator_in_a_nested_variable_is_rejected",
    },
    Property {
        // An unknown key is one error: the walk does not look below it.
        family: "Filter input validation",
        name: "unknown_key_is_one_error: nothing below an unknown key is reported",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/filter_shape/walk.rs literal_fields",
        model_ref: "FilterInputShape (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_filter_unknown.rs unknown_field_in_a_literal_filter_is_rejected",
    },
    Property {
        // A variable that stands for a whole `_and`/`_or` list is found at
        // its position and checked as a list, never skipped.
        family: "Filter input validation",
        name: "whole_list_variable_is_checked: a variable at a list key is checked as a list",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/filter_shape/walk.rs shape_at, variable_list; crates/engine/query/src/query_parse/filter_shape/mod.rs check",
        model_ref: "FilterInputShape (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/tests/integration/filter_shape_checks.rs a_whole_list_variable_under_and_is_checked; tools/integration-test/tests/testo/query/simple/with_filter_unknown.rs unknown_field_in_a_whole_and_list_variable_is_rejected",
    },
    Property {
        // A literal error under any root, an excluded mutation included,
        // wins over every variable error.
        family: "Filter input validation",
        name: "literal_anywhere_wins / excluded_literal_is_reported: literal errors win across roots",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/filter_shape/mod.rs check, Found; crates/engine/query/src/query_parse/validation.rs check_filter_shapes; crates/engine/query/src/query_parse/parser.rs parse_selection_to_mutations",
        model_ref: "FilterInputShape (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_filter_unknown.rs a_literal_error_in_a_later_root_wins_over_a_variable_error; tools/integration-test/tests/testo/mutation/delete/with_filter_unknown.rs a_skipped_delete_with_an_unknown_filter_field_is_rejected, a_delete_in_an_excluded_inline_fragment_is_rejected",
    },
    Property {
        // Of two equal selectors the parser keeps the written one, so its
        // error doesn't depend on which came first.
        family: "Filter input validation",
        name: "repeated_mistake_is_literal: a selector written out and repeated as a variable gives the written one's error",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/parser.rs keep_literal_selectors",
        model_ref: "FilterInputShape (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_aggregate_selector_unknown.rs a_written_selector_repeating_a_variable_gives_the_error, a_written_selector_repeating_a_variable_below_a_relation_gives_the_error",
    },
    Property {
        // Over documents, a selector the check accepts names a number and holds only known
        // keys, so an aggregate never answers for a field it cannot read.
        family: "Filter input validation",
        name: "accepted_selector_reads_a_number: an accepted selector over documents names a number (a date for EARLIEST and LATEST) or gives a well-formed duration, never both, and has no unknown key",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/filter_shape/selector.rs check",
        model_ref: "FilterInputShape (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_aggregate_selector_unknown.rs an_average_of_a_date_is_refused, an_unknown_key_in_a_count_is_refused, a_group_aggregate_without_a_field_is_refused; tools/integration-test/tests/testo/query/simple/with_date_maths.rs a_date_extreme_of_a_field_that_is_no_date_is_refused, an_aggregate_duration_with_an_unknown_or_missing_part_is_refused",
    },
    Property {
        // A selector that gives both a field and a duration is refused with
        // that one error, never answered by choosing one of them.
        family: "Filter input validation",
        name: "both_given_is_one_error: a selector with both a field and a duration is refused with the one error that says so",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/filter_shape/selector.rs check",
        model_ref: "FilterInputShape (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_date_maths.rs an_aggregate_takes_a_field_or_a_duration",
    },
    Property {
        // Inside a document the selector has no `field`: the list or number
        // itself has to be one the aggregate takes.
        family: "Filter input validation",
        name: "accepted_values_are_taken: an aggregate of a document's own values reads a field it takes",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/filter_shape/selector.rs check, host",
        model_ref: "FilterInputShape (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_aggregate_selector_unknown.rs a_sum_of_a_list_of_text_is_refused, valid_selectors_still_answer",
    },
    Property {
        // A count never ignores a selector it does not understand.
        family: "Filter input validation",
        name: "accepted_count_ignores_nothing: an accepted COUNT selector is an object with no unknown key",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/filter_shape/selector.rs check",
        model_ref: "FilterInputShape (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_aggregate_selector_unknown.rs a_count_selector_variable_that_is_no_object_is_refused, an_unknown_key_in_a_count_is_refused",
    },
    Property {
        // Loading the related collections by ID answers as loading all does.
        family: "Filter input validation",
        name: "related_only_sees_the_same: loading only the related collections gives the same answer",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/filter_shape/mod.rs check, load_related",
        model_ref: "FilterInputShape (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/tests/integration/filter_shape_checks.rs a_numeric_relation_aggregate_loads_only_the_related_collection; tools/integration-test/tests/testo/query/simple/with_aggregate_selector_unknown.rs text_of_a_relation_two_levels_down_is_refused",
    },
];
