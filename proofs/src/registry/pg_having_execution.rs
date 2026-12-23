use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres HAVING execution",
        name: "Identity / CountSemantics / WindowAfterHaving / OuterWindow / NullRejected / QuotedPercent / EscapeOrder / CombinedPage / EmptyPage / SqlFilter",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/having/bind.rs Binder::expression; crates/database/pg-compat/src/handler/having/aggregate.rs Aggregate::accumulate; crates/database/pg-compat/src/handler/having/plan.rs Plan::finish; crates/database/pg-compat/src/handler/having/expression.rs Expression::evaluate; crates/database/pg-compat/src/handler/having/pattern.rs escape_char, matches",
        model_ref: "PgHavingExecution.tla; MC_PgHavingExecution_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/having.rs implicit_groups_keep_expression_identity, grouped_values_are_filtered_before_pagination; tools/integration-test/tests/testo/pg_compat/having/join.rs grouped_joins_keep_count_and_group_identity",
    },
    Property {
        family: "Postgres HAVING execution",
        name: "label_independent / different_functions / threshold_independent_metadata / null_does_not_count / present_counts / null_does_not_count_distinct / repeated_distinct_value / numeric_key_agreement / unknown_never_passes / rejected_prefix / exact_large_integer / missing_pattern / absent_pattern / absent_text / outer_page / combined_page / zero_page / local_filter",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/having/bind.rs Binder::expression, Binder::function; crates/database/pg-compat/src/handler/having/aggregate.rs Aggregate::accumulate; crates/database/pg-compat/src/handler/having/value.rs compare, key, truth; crates/database/pg-compat/src/handler/having/plan.rs Plan::describe, Plan::finish; crates/database/pg-compat/src/handler/having/expression.rs Expression::evaluate; crates/database/pg-compat/src/handler/having/pattern.rs escape_char",
        model_ref: "PgHavingExecution (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/having.rs implicit_groups_keep_expression_identity, grouped_values_are_filtered_before_pagination; tools/integration-test/tests/testo/pg_compat/having/join.rs grouped_joins_keep_count_and_group_identity",
    },
];
