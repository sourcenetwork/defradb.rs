use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";
pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Postgres HAVING over joins",
    name: "SameRows / OnePage / EmptyPage / NoRead / Answered",
    axis: Tla,
    anchor: "crates/database/pg-compat/src/handler/having/join.rs needs_sql, split_where, row, handle_join_having; crates/database/pg-compat/src/handler/query_join.rs applies_to_input, walk_join; crates/database/pg-compat/src/bridge/expr.rs compares_exactly; crates/database/pg-compat/src/handler/having/plan.rs Plan::bind_mode, Plan::finish",
    model_ref: "PgHavingJoin.tla; MC_PgHavingJoin_{Green,Red_*}.cfg",
    tiers: &[Boundary],
    bound_by: "tools/integration-test/tests/testo/pg_compat/having/join.rs grouped_joins_keep_count_and_group_identity",
}];
