use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "pg-compat";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres grouped join",
        name: "request_space: each rendered predicate must fit with the live JOIN state",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/query_join.rs join_request, handle_join",
        model_ref: "PgGroupedJoin.request_space",
        tiers: &[Contract],
        bound_by: "crates/database/pg-compat/src/handler/query_join/width.rs join_requests_must_fit_before_dispatch",
    },
    Property {
        family: "Postgres grouped join",
        name: "INV_Bind / INV_Space: Describe and execution agree before fetching; predicate scratch and retained indexes fit the statement allowance",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/dml.rs describe_target; crates/database/pg-compat/src/bridge/join.rs translate_join, validate_with; crates/database/pg-compat/src/handler/query_join/bind.rs BoundJoin::bind; crates/database/pg-compat/src/handler/query_join/predicate.rs key_predicate; crates/database/pg-compat/src/handler/query_join.rs WalkOn::build, handle_join",
        model_ref: "MC_PgJoinAdmission_{Green,Red_NoData,Red_SkipCte,Red_IgnoreArgs,Red_Coerce,Red_Late,Red_Keep,Red_EarlyLeft,Red_EarlyRight,Red_Wrap,Red_EncodeFirst}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/pg_compat/grouped_join.rs joins_report_sqlstates_and_messages; tools/integration-test/tests/testo/pg_compat/grouped_join/memory.rs joins_bound_each_statements_working_memory; crates/database/pg-compat/src/handler/query_join/width.rs a_join_cannot_describe_more_columns_than_a_data_row_can_carry, join_requests_must_fit_before_dispatch",
    },
    Property {
        family: "Postgres grouped join",
        name: "INV_Inputs / INV_Group / INV_Results / INV_Bounds: fetch qualified inputs, finish the selected groups in bounded slices and return typed results in SELECT order",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/join.rs translate_join; crates/database/pg-compat/src/handler/query_join.rs build_field_list, JoinWalker::advance; crates/database/pg-compat/src/handler/query_join/grouped.rs encode_grouped_join_rows, AggregateState::add, AggregateState::finish",
        model_ref: "MC_PgGroupedJoin_{Green,Red_DropInput,Red_WrongSide,Red_WrongKey,Red_EarlyLimit,Red_CountNull,Red_EmptyZero,Red_CountOnly,Red_KeysFirst,Red_WrongType,Red_NoPause,Red_KeepAll}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/pg_compat/grouped_join.rs aggregates_use_joined_values; crates/database/pg-compat/src/handler/query_join/tests.rs grouped_join_fetches_qualified_inputs, grouped_join_encodes_values_and_nulls, grouped_join_pages_complete_groups_and_preserves_types, grouped_join_separates_both_sides_of_a_self_join, grouped_join_yields_and_bounds_distinct_state",
    },
    Property {
        family: "Postgres grouped join",
        name: "cte_exact: an unused WITH definition can be skipped only when every nested body is allowed",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/join.rs validate_with",
        model_ref: "PgGroupedJoin.cte_exact",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/pg_compat/catalog/joins.rs join_binding_agrees_on_describe_and_execute; tools/integration-test/tests/testo/pg_compat/grouped_join.rs joins_report_sqlstates_and_messages",
    },
    Property {
        family: "Postgres grouped join",
        name: "fold_exact / finish_exact: COUNT(*) counts rows, COUNT(field) counts values and SUM, AVG, MIN and MAX use non-null values or return NULL when there are none",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/query_join/bind.rs BoundJoin::bind; crates/database/pg-compat/src/handler/query_join/grouped.rs Key::on, AggregateState::add, AggregateState::finish, Budget::debit; crates/database/pg-compat/src/handler/query_join/predicate.rs key_predicate; crates/database/pg-compat/src/handler/query_join.rs WalkOn::build, JoinRowEncoder::value, encode_join_rows",
        model_ref: "PgGroupedJoin.comparable_swap / json_integer_match / json_string_ne_number / fold_exact / finish_exact / mean_update / debit_exact / spend_exact",
        tiers: &[Contract],
        bound_by: "crates/database/pg-compat/src/handler/query_join/tests.rs grouped_join_encodes_values_and_nulls, grouped_join_preserves_integer_precision_and_distinct_values, grouped_join_float_keys_and_mean, grouped_join_yields_and_bounds_distinct_state; tools/integration-test/tests/testo/pg_compat/grouped_join/numbers.rs joined_aggregates_preserve_real_and_nested_json_numbers, joins_match_json_numbers_but_not_numeric_strings",
    },
];
