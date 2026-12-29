use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat, db";

const SCHEMA_TESTS: &str = "tools/integration-test/tests/testo/pg_compat/schema_changes.rs a_schema_change_is_undone_by_rollback, a_dropped_table_with_rows_can_be_created_again_empty, a_change_that_cannot_be_applied_is_refused_and_changes_nothing";

const RACE_TESTS: &str = "tools/integration-test/tests/testo/pg_compat/transactions.rs two_transactions_that_take_one_name_do_not_both_commit";

const BUILD_TESTS: &str = "crates/database/pg-compat/tests/wire.rs a_unique_index_the_build_cannot_fill_is_dropped_and_refused, an_index_that_failed_before_is_not_the_statements_to_drop";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres schema changes",
        name: "INV_NoOrphans / INV_NamesDistinct / INV_Atomic / INV_Rollback",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/ddl.rs DdlScope",
        model_ref: "MC_PgSchemaChange_{Green,Red_NoNameCheck,Red_PartialStatement,Red_LeakyRollback,Red_DropKeepsRows,Red_DropKeepsIndexes,Red_DropIgnoresDependents}.cfg",
        tiers: &[Behavioral],
        bound_by: SCHEMA_TESTS,
    },
    Property {
        family: "Postgres schema changes",
        name: "INV_NamesDistinct under concurrent transactions",
        axis: Tla,
        anchor: "crates/database/db/src/index/client.rs catalog_in",
        model_ref: "MC_PgNameRace_{Green,Red_NoValidation}.cfg",
        tiers: &[Behavioral],
        bound_by: RACE_TESTS,
    },
    Property {
        family: "Postgres schema changes",
        name: "INV_Enforces / INV_Refused / INV_OthersUntouched / INV_SiblingWithCommit",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/ddl.rs refuse_unbuilt",
        model_ref: "MC_PgUniqueBuild_{Green,Red_NoVerify,Red_KeepFailed,Red_DropAsCaller,Red_DropAnyFailed,Red_LateCheck}.cfg",
        tiers: &[Behavioral],
        bound_by: BUILD_TESTS,
    },
];
