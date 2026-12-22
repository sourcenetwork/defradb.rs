use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/conflict_target.rs a_partial_conflict_target_leaves_existing_rows_unchanged; ",
    "crates/database/pg-compat/src/bridge/tests.rs upsert_rejects_conflict_column_missing_from_insert, upsert_do_update_requires_column_target, upsert_filters_check_and_update_by_every_conflict_column, upsert_do_nothing_rejects_named_constraint, upsert_rejects_conditional_update_instead_of_ignoring_predicate, upsert_do_nothing_without_target_stays_on_insert_path",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres conflict target",
        name: "INV_Admission / INV_Both / INV_NullInsert",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/dml.rs translate_upsert",
        model_ref: "MC_PgConflictTarget_{Green,Red_Empty,Red_Drop,Red_Different,Red_Where,Red_Named,Red_Nothing,Red_NullCheck,Red_NullUpdate}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres conflict target",
        name: "complete / same_nonempty / reject_where / reject_named / null_insert",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/dml.rs translate_upsert",
        model_ref: "PgConflictTarget (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
