use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/conflict_target.rs upsert_values_batch_is_atomic; ",
    "crates/database/pg-compat/src/bridge/tests.rs unary_plus_in_numeric_predicates_preserves_the_value, signs_require_numeric_literals, upsert_filters_check_and_update_by_every_conflict_column",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres signed literals",
        name: "INV_Type / INV_Value",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/expr.rs expr_to_graphql_value, typed_graphql_value",
        model_ref: "MC_PgSignedLiteral_{Green,Red_Type,Red_Plus,Red_Minus,Red_Cast,Red_Text,Red_MinusType,Red_PlusType,Red_PlusFirst,Red_NoPlus}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres signed literals",
        name: "plus_preserves / minus_negates / cast_preserves / reject_non_number / text_plus / predicate_preserves",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/expr.rs expr_to_graphql_value, typed_graphql_value, translate_binary_op, translate_where",
        model_ref: "PgSignedLiteral (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
