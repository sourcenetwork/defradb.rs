use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres HAVING execution",
        name: "Identity / CountSemantics / WindowAfterHaving / OnePage / WithinBudget / NoFalseRefusal",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/having/mod.rs push_rows; crates/database/pg-compat/src/handler/having/memory.rs Budget::debit; crates/database/pg-compat/src/handler/having/bind.rs Binder::function; crates/database/pg-compat/src/handler/having/aggregate.rs Aggregate::accumulate; crates/database/pg-compat/src/handler/having/plan.rs Plan::push, Plan::finish",
        model_ref: "PgHavingExecution.tla; MC_PgHavingExecution_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/having.rs implicit_groups_keep_expression_identity, grouped_values_are_filtered_before_pagination; tools/integration-test/tests/testo/pg_compat/having/memory.rs having_pages_its_input_and_bounds_its_groups; crates/database/pg-compat/tests/wire.rs having_reads_every_page_from_one_snapshot",
    },
    Property {
        family: "Postgres HAVING execution",
        name: "bound_slot / earlier_slots_stay / having_tests_its_own_aggregate / label_picks_the_wrong_column / literal_order_exact / different_functions / threshold_independent_metadata / null_does_not_count / present_counts / null_does_not_count_distinct / repeated_distinct_value / numeric_key_agreement / unknown_never_passes / rejected_prefix / exact_large_integer / absent_pattern / absent_text / absent_operand_never_passes / safe_read_filter / unsafe_read_filter / limit_first_shortens_the_page / zero_page",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/having/bind.rs Binder::expression, Binder::function; crates/database/pg-compat/src/handler/having/aggregate.rs Aggregate::accumulate; crates/database/pg-compat/src/handler/having/value.rs compare, key, truth; crates/database/pg-compat/src/handler/having/decimal.rs Decimal::order_of; crates/database/pg-compat/src/handler/having/plan.rs Plan::describe, Plan::finish; crates/database/pg-compat/src/handler/having/expression.rs Expression::evaluate; crates/database/pg-compat/src/handler/having/pattern.rs escape_char, matches; crates/database/pg-compat/src/handler/having/join.rs needs_sql",
        model_ref: "PgHavingExecution (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/having.rs implicit_groups_keep_expression_identity, grouped_values_are_filtered_before_pagination; tools/integration-test/tests/testo/pg_compat/having/memory.rs having_pages_its_input_and_bounds_its_groups; crates/database/pg-compat/tests/wire.rs having_reads_every_page_from_one_snapshot; tools/integration-test/tests/testo/pg_compat/having/join.rs grouped_joins_keep_count_and_group_identity",
    },
    Property {
        family: "Postgres HAVING patterns",
        name: "NullRejected / EscapeOrder / QuotedPercent / Answered",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/having/expression.rs Expression::evaluate; crates/database/pg-compat/src/handler/having/pattern.rs escape_char, matches",
        model_ref: "PgHavingPattern.tla; MC_PgHavingPattern_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/having.rs grouped_values_are_filtered_before_pagination",
    },
    Property {
        family: "Postgres HAVING over joins",
        name: "SameRows / OnePage / EmptyPage / Answered",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/having/join.rs needs_sql, split_where, row, handle_join_having; crates/database/pg-compat/src/handler/query_join.rs applies_to_input, walk_join; crates/database/pg-compat/src/handler/having/plan.rs Plan::bind_mode, Plan::finish",
        model_ref: "PgHavingJoin.tla; MC_PgHavingJoin_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/having/join.rs grouped_joins_keep_count_and_group_identity",
    },
];
