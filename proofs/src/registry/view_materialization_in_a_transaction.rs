use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View materialization in a transaction",
        name: "INV_ExplicitDoesNotRetry / INV_ExplicitNeverSucceeds: waiting for cleanup cannot refresh a caller-owned snapshot",
        axis: Tla,
        anchor: "crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections",
        model_ref: "MC_ViewAcpCleanupWait_{Green_Explicit,Green_Autocommit,Red_RetryExplicit}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/external_view_snapshot.rs an_explicit_add_view_returns_when_its_snapshot_holds_a_cleanup_claim",
    },
    Property {
        family: "View materialization in a transaction",
        name: "explicit_returns / waiting_is_autocommit: an explicit cleanup observation returns to its caller instead of waiting",
        axis: Lean,
        anchor: "crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections",
        model_ref: "ViewAcpCleanupWait.explicit_returns / ViewAcpCleanupWait.waiting_is_autocommit",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/access/external_view_snapshot.rs an_explicit_add_view_returns_when_its_snapshot_holds_a_cleanup_claim",
    },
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
        anchor: "crates/database/db/src/view/ops.rs DB::register_refresh_actions, DB::refresh_views_with_actions",
        model_ref: "MC_RefreshActionVisibility_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/view/ops.rs refresh_registration_failure_preserves_previous_action; tools/integration-test/tests/testo/txn/view_materialization.rs failed_refresh_in_txn_leaves_a_visible_action",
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
        name: "INV_CommittedKeeps / INV_UnknownSettled / INV_NoOrphan / INV_NoActionSettles",
        axis: Tla,
        anchor: "crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections, DbTransactionRegistry::abandon_view_acp_registrations, DB::claim_view_acp_cleanup, DB::finish_view_acp_cleanup; crates/database/db/src/txn/mod.rs OwedAcpRegistration::run_keeping_prefix, DbTxn::stage_view_acp_registration, may_have_committed",
        model_ref: "MC_AddViewAcpCleanup_{Green,Green_*,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/external_view_cleanup.rs a_view_list_refused_part_way_undoes_the_registrations_before_it, a_lost_registration_answer_undoes_every_object_the_provider_holds, a_partial_twin_keeps_only_the_object_its_view_uses, a_losing_add_view_keeps_the_object_its_committed_twin_uses, a_twin_add_view_started_during_cleanup_keeps_its_object, an_add_view_whose_commit_is_unknown_keeps_its_registration, an_add_view_whose_commit_did_not_land_ends_its_refresh_action, a_refresh_whose_commit_landed_leaves_no_failed_action",
    },
    Property {
        family: "View materialization in a transaction",
        name: "INV_NoLateSample",
        axis: Tla,
        anchor: "crates/database/db/src/downsample/validate.rs DB::validate_downsample_write; crates/database/db/src/downsample/plan.rs DB::staged_downsample_plans; crates/database/db/src/txn/catalog.rs Catalog::created_downsamples",
        model_ref: "MC_DownsampleWriteInTxn_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/txn/view_materialization.rs a_downsample_added_in_the_transaction_checks_its_later_source_writes",
    },
];
