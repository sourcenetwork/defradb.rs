use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/conflict_target.rs upsert_values_batch_is_atomic; ",
    "tools/integration-test/tests/testo/pg_compat/conflict_target/paging.rs paged_returning_counts_every_affected_row, paging_limits_refuse_before_execution_and_release_slots; ",
    "crates/database/pg-compat/tests/wire.rs failed_upsert_batch_never_commits_its_prefix, resumed_upsert_counts_all_returned_rows_in_each_portal, delete_returning_survives_collection_removal_after_dispatch; ",
    "crates/database/db/tests/write/batch_retry.rs atomic_executor_rechecks_and_sees_its_own_writes_after_a_commit_conflict; ",
    "crates/database/pg-compat/src/bridge/tests.rs upsert_validates_every_row_before_execution, upsert_translates_every_values_row_in_order",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres upsert batch",
        name: "INV_Admission / INV_Special / INV_Tracking / INV_Tally / INV_Tag / INV_Recovery / INV_Portals",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/wire/connection.rs begin_execute, start_send, end_execute; crates/database/pg-compat/src/wire/process.rs run, dispatch, report",
        model_ref: "MC_PgPortalPaging_{Green,Red_Bind,Red_Bytes,Red_Capacity,Red_Close,Red_Complete,Red_Cross,Red_Delete,Red_Drain,Red_Failed,Red_Fresh,Red_Insert,Red_Other,Red_Overwrite,Red_Recovery,Red_Resume,Red_Skip,Red_Sync,Red_Unlimited,Red_Unnamed,Red_Update,Red_Wait,Red_Aborted,Red_Finished,Red_Missing,Red_EndBlock,Red_Implicit,Red_KeepEndBlock,Red_KeepImplicit,Red_KeepSync,Red_KeepClose,Red_KeepUnnamed,Red_DropBind,Red_IgnorePortal}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres upsert batch",
        name: "paging_count",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/wire/connection.rs begin_execute, start_send, end_execute",
        model_ref: "PgUpsertBatch (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres upsert batch",
        name: "INV_Width / INV_NoPrefix / INV_Complete",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/execute.rs handle_upsert, run_upsert_rows",
        model_ref: "MC_PgUpsertBatch_{Green,Red_Commit,Red_Drop,Red_Early,Red_Late,Red_Read,Red_Replay,Red_Skip}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres upsert batch",
        name: "all_widths / no_prefix / complete_count",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/dml.rs translate_upsert",
        model_ref: "PgUpsertBatch (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
