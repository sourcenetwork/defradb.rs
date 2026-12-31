use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/ddl_transaction.rs a_rolled_back_reference_is_never_followed, a_committed_reference_cascades, a_statement_outside_a_block_registers_at_once, a_reference_is_private_to_its_transaction_until_it_commits, a_failed_block_commits_nothing, a_refused_commit_registers_nothing, keys_and_indexes_follow_their_transaction, references_follow_their_transaction_in_the_catalog, a_transaction_stages_a_bounded_amount, a_session_that_ends_registers_nothing; ",
    "crates/database/pg-compat/src/handler/references.rs staged_statements_come_back_in_order, a_transaction_stages_a_bounded_amount, a_transaction_may_stage_exactly_the_bound; ",
    "crates/database/pg-compat/tests/wire.rs a_commit_publishes_what_its_block_registered_when_it_is_durable, a_statement_publishes_what_it_registered_when_its_commit_is_durable, a_session_its_token_ends_publishes_nothing_it_staged; ",
    "crates/database/pg-compat/src/handler/mod.rs a_commit_that_lands_after_its_caller_went_away_still_publishes, a_transaction_that_ends_without_committing_keeps_no_hand_over; ",
    "crates/database/pg-compat/src/handler/auth.rs a_startup_parameter_cannot_stage_ddl",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres DDL transaction",
        name: "INV_Private / INV_Dropped / INV_Atomic / INV_Committed / INV_Auto / INV_Staged / INV_ReadOwn / INV_NoGap / INV_Handed / the Cancel step",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/references.rs stage_references, staged_ddl, publication, withdrawal, hand_over, take_back, publish_on_commit, publication_of, ddl_view; crates/database/pg-compat/src/handler/mod.rs handle_begin_single, handle_commit_single, handle_discard_single, abandon_open_txn; crates/engine/query/src/executor.rs on_commit_in_txn, on_abort_in_txn",
        model_ref: "MC_PgDdlTransaction_{Green,Red_Global,Red_LateHook,Red_KeepHanded,Red_CancelTakesBack,Red_LeakRollback,Red_LeakAbandon,Red_FailedCommit,Red_EarlyConflict,Red_HideOwn,Red_LazyAuto,Red_Piecemeal,Red_KeepStaged,Red_DropCommit}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres DDL transaction",
        name: "publish_foreign_keys / publish_append / rollback_leaves_no_trace / commit_publishes_the_log / block_sees_its_own / hand_over_leaves_published / hook_publishes_the_commit / refused_commit_is_a_rollback / abandon_publishes_nothing / hook_ignores_the_session",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/metadata.rs DdlMetadata; crates/database/pg-compat/src/handler/references.rs stage_references, hand_over, publication, publish_on_commit, ddl_view",
        model_ref: "PgDdlTransaction (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
