use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/conflict_target.rs upsert_values_batch_is_atomic; ",
    "tools/integration-test/tests/testo/pg_compat/catalog/plus.rs prepared_plus_follows_the_column; ",
    "crates/database/pg-compat/src/bridge/tests.rs unary_plus_in_numeric_predicates_preserves_the_value, signs_require_numeric_literals, upsert_filters_check_and_update_by_every_conflict_column, quoted_operands_follow_the_column_before_signs_apply",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres signed literals",
        name: "INV_Boundary",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/params.rs parameter_literal",
        model_ref: "MC_PgSignedLiteral_{Green,Red_FuseMinus}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/catalog/plus.rs prepared_plus_follows_the_column",
    },
    Property {
        family: "Postgres signed literals",
        name: "no_bound_comment / negative_binding / other_binding",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/params.rs parameter_literal",
        model_ref: "PgSignedLiteral (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/catalog/plus.rs prepared_plus_follows_the_column",
    },
    Property {
        family: "Postgres signed literals",
        name: "INV_Predicate",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/expr.rs WhereFilter::literal, translate_where",
        model_ref: "MC_PgSignedLiteral_{Green,Red_SkipRange}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/catalog/plus.rs prepared_plus_follows_the_column; crates/database/pg-compat/src/bridge/tests.rs quoted_operands_follow_the_column_before_signs_apply",
    },
    Property {
        family: "Postgres signed literals",
        name: "INV_Type / INV_Value",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/expr.rs typed_graphql_value",
        model_ref: "MC_PgSignedLiteral_{Green,Red_Type,Red_Plus,Red_Minus,Red_Cast,Red_Text,Red_MinusType,Red_PlusType,Red_PlusFirst,Red_PlusNegate,Red_NoPlus,Red_Parse,Red_Parser,Red_Finite,Red_Overflow,Red_QuotedType,Red_Raw,Red_Negate,Red_Hint,Red_QuotedText,Red_TextQuote,Red_Bool,Red_BoolFallback}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres signed literals",
        name: "plus_preserves / minus_negates / cast_preserves / reject_non_number / text_plus / quoted_number_plus / signed_quoted_text / quoted_integer_checked / invalid_quoted_number / quoted_float_negates / bare_integer_checked / predicate_preserves / predicate_rejects",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/expr.rs typed_graphql_value, translate_binary_op, translate_where",
        model_ref: "PgSignedLiteral (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
