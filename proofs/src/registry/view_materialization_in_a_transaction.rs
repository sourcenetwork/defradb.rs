use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View materialization in a transaction",
        name: "INV_Isolated / INV_OwnWrites / INV_Savepoint / INV_WholeCommit",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::refresh_views_with_txn; crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections, DbTransactionRegistry::refresh_views_in_txn; crates/database/db/src/downsample/execute.rs DB::bootstrap_downsamples_with_txn",
        model_ref: "MC_ViewInTxn_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/txn/view_materialization.rs refresh_replaces_the_cache_at_the_statement_and_can_be_discarded, failed_refresh_in_txn_keeps_the_cache_and_earlier_writes, explicit_refresh_conflict_preserves_the_newer_cache",
    },
    Property {
        family: "View materialization in a transaction",
        name: "INV_NoPartialStart / INV_VisibleOutcome",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::register_refresh_actions, DB::refresh_views_with_actions, DB::register_refresh_actions_for",
        model_ref: "MC_RefreshActionVisibility_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/view/ops.rs refresh_registration_failure_preserves_previous_action; tools/integration-test/tests/testo/txn/view_materialization.rs failed_refresh_in_txn_leaves_a_visible_action",
    },
    Property {
        family: "View materialization in a transaction",
        name: "INV_UnknownNotError / INV_RefusedIsError",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::refresh_views_as, commit_may_have_landed",
        model_ref: "MC_RefreshCommitOutcome_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/view/ops.rs an_indeterminate_action_start_leaves_no_in_progress_record, an_indeterminate_refresh_commit_does_not_create_an_errored_action",
    },
    Property {
        family: "View materialization in a transaction",
        name: "INV_OneClaim / INV_CommitCompletion",
        axis: Tla,
        anchor: "crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections, DbTransactionRegistry::add_view_attempt",
        model_ref: "MC_AddViewAction_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/external_registration.rs a_branchable_view_completes_one_action_across_registration_attempts, a_failed_branchable_view_undoes_its_external_registration, a_view_attempt_that_conflicts_at_commit_announces_completion_once; tools/integration-test/tests/testo/txn/view_materialization.rs autocommit_add_view_completes_its_refresh_action",
    },
    Property {
        family: "View materialization in a transaction",
        name: "INV_CommittedKeeps / INV_UnknownUntouched / INV_NoOrphan / INV_CancelledClears / INV_OwedDurable / INV_OwedAuthorized",
        axis: Tla,
        anchor: "crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections, RegistrationCleanup, settle_uncommitted_view, DB::abandon_view_acp_registrations; crates/database/db/src/view/cleanup.rs DB::stage_view_acp_cleanup, DB::settle_view_acp_cleanup, DB::resume_view_acp_cleanup, PendingViewAcpCleanup; crates/database/db/src/view/ops.rs commit_may_have_landed, DB::stage_refresh_action_starts, DB::wait_action_start_gate; crates/database/db/src/txn/mod.rs OwedAcpRegistration::run_keeping_prefix, OwedAcpRegistration::unregister, OwedAcpRegistration::unregister_with_authority",
        model_ref: "MC_AddViewAcpCleanup_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/external_view_cleanup.rs a_view_list_refused_part_way_undoes_the_registrations_before_it, a_losing_add_view_keeps_the_object_its_committed_twin_uses, an_add_view_whose_commit_is_unknown_keeps_its_registration, a_dropped_add_view_unregisters_the_object_it_has_not_committed, an_add_view_dropped_before_it_reads_its_registration_unregisters_the_object, a_dropped_add_view_at_the_action_start_gate_clears_its_refresh_action, a_dropped_add_view_cleanup_resumes_after_provider_recovery, a_delegated_add_views_cleanup_keeps_its_authority_across_a_retry_and_a_restart",
    },
    Property {
        family: "View materialization in a transaction",
        name: "INV_NoLateSample / INV_PatchOffUnchecked / INV_PatchOnChecked / INV_InvalidatedDefinitionKept",
        axis: Tla,
        anchor: "crates/database/db/src/downsample/validate.rs DB::validate_downsample_write; crates/database/db/src/downsample/plan.rs DB::staged_downsample_plans; crates/database/db/src/txn/catalog.rs Catalog::add, Catalog::add_named, Catalog::invalidate, Catalog::mark_created, Catalog::remove, Catalog::created_downsamples",
        model_ref: "MC_DownsampleWriteInTxn_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/src/txn/catalog.rs a_created_downsample_follows_its_cached_definition; tools/integration-test/tests/testo/txn/view_materialization.rs a_downsample_added_in_the_transaction_checks_its_later_source_writes, a_downsample_patched_off_in_the_transaction_stops_checking_source_writes, a_downsample_patched_back_on_in_the_transaction_checks_source_writes",
    },
];
