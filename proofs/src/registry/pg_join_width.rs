use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/join_width.rs a_left_join_miss_keeps_the_next_tables_columns_in_place, a_join_page_counts_the_whole_third_group, a_prepared_join_describes_and_executes_an_empty_page, join_errors_do_not_depend_on_reading_rows, a_grouped_join_describes_and_counts_the_qualified_key; ",
    "crates/database/pg-compat/src/handler/query_join.rs sql_limit_visits_only_the_needed_database_join_paths; ",
    "crates/database/pg-compat/src/handler/query_join/width.rs aliased_left_join_preserves_slots_through_a_chained_join, a_repeated_left_join_wildcard_expands_each_occurrence_once, a_repeated_qualified_wildcard_preserves_both_projections, interleaved_items_keep_select_order_across_a_limited_left_join, a_float_slot_keeps_its_type_across_misses_and_integral_samples, a_miss_groups_with_null_but_not_empty_text, a_parenthesised_join_describes_the_columns_it_executes, a_plain_select_is_not_a_join_to_describe, a_quoted_star_qualifier_binds_only_its_own_table, a_quoted_star_without_a_match_is_a_missing_relation; ",
    "crates/database/pg-compat/src/bridge/tests.rs join_refuses_a_non_equality_on_predicate",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres join width",
        name: "INV_Header / INV_Width / INV_Position / INV_Group",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/query_join/bind.rs expand_wildcards, BoundJoin::bind; crates/database/pg-compat/src/handler/query_join.rs JoinWalker::window, encode_join_rows; crates/database/pg-compat/src/handler/query_join/grouped.rs encode_grouped_join_rows",
        model_ref: "MC_PgJoinWidth_{Green,Red_Drop,Red_Name,Red_Keys,Red_Merge,Red_Early}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres join width",
        name: "own_slots / wildcard_width / same_width / later_slot / missing_table",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/query_join/bind.rs expand_wildcards, BoundJoin::bind; crates/database/pg-compat/src/handler/query_join.rs JoinWalker::window, encode_join_rows",
        model_ref: "PgJoinWidth (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
