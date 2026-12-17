use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/conflict_target.rs a_partial_conflict_target_leaves_existing_rows_unchanged; ",
    "crates/database/pg-compat/src/bridge/tests.rs upsert_rejects_conflict_column_missing_from_insert, upsert_do_update_requires_column_target, upsert_filters_check_and_update_by_every_conflict_column, upsert_puts_every_values_row_in_one_mutation",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres conflict target",
        name: "INV_Admission / INV_Both",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/dml.rs translate_upsert",
        model_ref: "MC_PgConflictTarget_{Green,Red_Empty,Red_Drop,Red_Different}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres conflict target",
        name: "complete / same_nonempty",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/dml.rs translate_upsert",
        model_ref: "PgConflictTarget (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
