use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres HAVING execution",
        name: "Identity / CountSemantics / WindowAfterHaving / OnePage / WithinBudget / NoFalseRefusal / EarlyTypeCheck / ListHint / ProjectedOrder / InstantKey / WidthBound / NoIgnoredModifier / SyntheticFilter",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/having/mod.rs push_rows, having_source, handle_having; crates/database/pg-compat/src/bridge/dml.rs is_having; crates/database/pg-compat/src/handler/having/memory.rs Budget::debit; crates/database/pg-compat/src/handler/having/bind.rs Binder::function, Binder::comparison_items, check_comparable; crates/database/pg-compat/src/handler/having/value.rs instant; crates/database/pg-compat/src/handler/having/aggregate.rs Aggregate::accumulate; crates/database/pg-compat/src/handler/having/plan.rs Plan::bind_mode, Plan::push, Plan::finish",
        model_ref: "PgHavingExecution.tla; MC_PgHavingExecution_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/having.rs implicit_groups_keep_expression_identity, grouped_values_are_filtered_before_pagination; tools/integration-test/tests/testo/pg_compat/having/values.rs having_queries_keep_types_conditions_and_paging, having_refuses_what_it_does_not_apply; tools/integration-test/tests/testo/pg_compat/having/memory.rs having_pages_its_input_and_bounds_its_groups; crates/database/pg-compat/tests/wire.rs having_reads_every_page_from_one_snapshot",
    },
    Property {
        family: "Postgres HAVING execution",
        name: "bound_slot / earlier_slots_stay / having_tests_its_own_aggregate / label_picks_the_wrong_column / literal_order_exact / different_functions / threshold_independent_metadata / null_does_not_count / present_counts / null_does_not_count_distinct / repeated_distinct_value / numeric_key_agreement / first_key_keeps_its_type / equal_number_joins / unknown_never_passes / rejected_prefix / exact_large_integer / absent_pattern / absent_text / absent_operand_never_passes / safe_read_filter / unsafe_read_filter / inner_limit_then_offset / zero_page / equal_instants / timestamp_order / projected_order",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/having/bind.rs Binder::expression, Binder::function, Binder::comparison_items, check_comparable; crates/database/pg-compat/src/handler/having/aggregate.rs Aggregate::accumulate; crates/database/pg-compat/src/handler/having/value.rs compare, key, truth, Identity, instant; crates/database/pg-compat/src/handler/having/decimal.rs Decimal::order_of; crates/database/pg-compat/src/handler/having/plan.rs Plan::describe, Plan::bind_mode, Plan::finish; crates/database/pg-compat/src/handler/having/expression.rs Expression::evaluate; crates/database/pg-compat/src/handler/having/pattern.rs escape_char, matches; crates/database/pg-compat/src/handler/having/join.rs needs_sql",
        model_ref: "PgHavingExecution (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/having.rs implicit_groups_keep_expression_identity, grouped_values_are_filtered_before_pagination; tools/integration-test/tests/testo/pg_compat/having/values.rs having_queries_keep_types_conditions_and_paging, having_refuses_what_it_does_not_apply; tools/integration-test/tests/testo/pg_compat/having/memory.rs having_pages_its_input_and_bounds_its_groups; crates/database/pg-compat/tests/wire.rs having_reads_every_page_from_one_snapshot; tools/integration-test/tests/testo/pg_compat/having/join.rs grouped_joins_keep_count_and_group_identity",
    },
];
