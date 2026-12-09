use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const BINDING_WITNESSES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat.rs having_binds_and_refuses_aggregates_over_pg; ",
    "crates/database/pg-compat/src/handler/query_aggregate.rs ",
    "having_binds_parenthesized_aggregate_and_column, ",
    "having_refuses_unbound_ambiguous_and_reversed_comparisons",
);

const PREDICATE_WITNESSES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat.rs having_preserves_boolean_precedence_over_pg; ",
    "crates/database/pg-compat/src/handler/query_aggregate.rs ",
    "having_preserves_compound_operator_precedence",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres HAVING binding",
        name: "INV_UniqueBinding",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/aggregate.rs translate_having",
        model_ref: "PgHavingBinding.tla; MC_PgHavingBinding_{Green,Red_Missing,Red_Duplicate,Red_Argument}.cfg",
        tiers: &[Boundary],
        bound_by: BINDING_WITNESSES,
    },
    Property {
        family: "Postgres HAVING binding",
        name: "parentheses_preserve_identity / binds_iff_unique_argument / unrelated_projection_does_not_change_binding / column_count_does_not_bind_star",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/aggregate.rs parse_having_aggregate, translate_having",
        model_ref: "PgHavingBinding (lake build)",
        tiers: &[Boundary],
        bound_by: BINDING_WITNESSES,
    },
    Property {
        family: "Postgres HAVING binding",
        name: "INV_AndBeforeOr / INV_Parentheses",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/aggregate.rs translate_having; crates/database/pg-compat/src/handler/query_aggregate.rs evaluate_having",
        model_ref: "PgHavingBinding.tla; MC_PgHavingBinding_{Green,Red_Precedence,Red_Parentheses}.cfg",
        tiers: &[Boundary],
        bound_by: PREDICATE_WITNESSES,
    },
    Property {
        family: "Postgres HAVING binding",
        name: "translation_preserves_truth / and_before_or / parentheses_override_precedence",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/aggregate.rs translate_having; crates/database/pg-compat/src/handler/query_aggregate.rs evaluate_having",
        model_ref: "PgHavingBinding (lake build)",
        tiers: &[Boundary],
        bound_by: PREDICATE_WITNESSES,
    },
];
