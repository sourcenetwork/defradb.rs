use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/cascade.rs a_cyclic_cascade_preserves_the_requested_delete, ",
    "a_cascade_follows_only_the_requested_rows, a_cascade_does_not_follow_a_reference_of_a_dropped_table; ",
    "crates/database/pg-compat/src/handler/cascade.rs shared_predicates_run_once_but_distinct_keys_survive; ",
    "crates/database/pg-compat/tests/wire.rs a_cascade_whose_child_delete_fails_fails_the_statement_and_rolls_it_back, a_failed_cascade_aborts_or_keeps_open_the_transaction_it_runs_in",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres cascade walk",
        // Rollback covers only the autocommit branch of handle_delete_with_cascade.
        name: "INV_Once / INV_Root / INV_Keys / INV_Selected / INV_Reported / INV_Snapshot / INV_AutocommitRollback",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/dml.rs translate_delete; crates/database/pg-compat/src/handler/cascade.rs CascadePlan::schedule, cascade_children, handle_delete_with_cascade, delete_tree",
        model_ref: "MC_PgCascadeWalk_{Green,Red_Repeat,Red_Reverse,Red_Collapse,Red_Skip,Red_Widen,Red_Null,Red_Silent,Red_Fresh,Red_Partial}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres cascade walk",
        name: "repeated / unique / preserves_root / skip_null / follows_key",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/cascade.rs CascadePlan::schedule, cascade_children",
        model_ref: "PgCascadeWalk (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
