use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const PLAN: &str = "crates/database/pg-compat/src/handler/execute.rs DefraQueryHandler::execute_statement, execute_sql, commit_pipeline; crates/database/pg-compat/src/handler/mod.rs take_transaction, abandon_open_txn; crates/database/pg-compat/src/handler/protocol.rs DefraQueryHandler::on_sync; crates/database/pg-compat/src/wire/process.rs run, dispatch";
const CASE: &str = "tools/integration-test/tests/testo/pg_compat/write_pipeline.rs missing_portal_before_sync_rolls_back_completed_insert, flush_keeps_both_inserts_private_until_sync, explicit_transaction_survives_sync_until_commit, explicit_transaction_survives_sync_until_rollback, a_failed_statement_discards_an_earlier_write_at_sync, disconnect_before_sync_discards_the_write, a_pipeline_reads_its_own_writes_before_sync";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Extended writes share a transaction through Sync",
        name: "Extended writes share a transaction through Sync",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "PipelineCommit.staged / privateUntilSync / recovery / complete / callerOwned / disconnect",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Extended writes share a transaction through Sync",
        name: "Simple Query ends an implicit pipeline without Sync",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "PipelineCommit.simpleBoundary",
        tiers: &[Tier::Contract],
        bound_by: "tools/integration-test/tests/testo/pg_compat/write_pipeline.rs a_pipeline_reads_its_own_writes_before_sync, a_failed_simple_query_discards_the_group_without_sync",
    },
    Property {
        family: "Extended writes share a transaction through Sync",
        name: "A failed commit releases the handle without replay",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "PipelineCommit.failedCommit",
        tiers: &[Tier::Contract],
        bound_by: "crates/database/pg-compat/tests/wire.rs a_pipeline_releases_its_handle_on_commit_failure_or_disconnect",
    },
    Property {
        family: "Extended writes share a transaction through Sync",
        name: "INV_Group",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_PipelineCommit_{Green,Red_Last,Red_Eager,Red_Blind,Red_Flush,Red_Portal,Red_Sql,Red_Close,Red_Steal,Red_Drop}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
