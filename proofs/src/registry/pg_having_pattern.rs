use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";
pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Postgres HAVING patterns",
    name: "NullRejected / EscapeOrder / QuotedPercent / Answered",
    axis: Tla,
    anchor: "crates/database/pg-compat/src/handler/having/expression.rs Expression::evaluate; crates/database/pg-compat/src/handler/having/pattern.rs escape_char, matches",
    model_ref: "PgHavingPattern.tla; MC_PgHavingPattern_{Green,Red_*}.cfg",
    tiers: &[Boundary],
    bound_by: "tools/integration-test/tests/testo/pg_compat/having.rs grouped_values_are_filtered_before_pagination",
}];
