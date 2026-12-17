use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres transaction control",
        name: "isAbort_iff / lookalike_not_abort",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/params.rs is_abort_transaction, is_transaction_control; crates/database/pg-compat/src/bridge/mod.rs sql_to_graphql_typed",
        model_ref: "PgAbort (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/abort.rs abort_rolls_back_live_and_failed_transactions; crates/database/pg-compat/src/bridge/tests.rs abort_rolls_back_and_lookalikes_are_not_transaction_control",
    },
];
