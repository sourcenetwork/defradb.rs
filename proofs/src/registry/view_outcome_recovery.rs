use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Durable view action outcome recovery",
    name: "INV_NoLeaseSteal / INV_NoOverwrite / INV_LandedNotFailed / INV_VisibleBeforeEvent / INV_AckAfterEvent / INV_LiveOwnerBatchKept / LIVE_RecoveredWhenHealthy / LIVE_RetiredSettled / RetireKeepsLease / INV_RetiredUnacked / AckRetiredOnlyReleasesOwnClaim",
    axis: Tla,
    anchor: "crates/database/db/src/database/action/view_recovery.rs DB::stage_view_action_batch, DB::checkpoint_view_action_attempt, DB::recover_view_action_batch, DB::acknowledge_view_action_batch; crates/database/db/src/database/action/view_outcome.rs DB::reconcile_view_action_batch, DB::restore_completed_view_actions; crates/database/db/src/database/action.rs DB::register_action_with_subject, WriteAction::run, ActiveAction::overlaps_live_owner; crates/database/db/src/owed/task.rs DB::owed_kinds",
    model_ref: "MC_ViewOutcomeRecovery_{Green,Green_Healthy,Red_*}.cfg; MC_ViewRetiredBatch_{Green,Red_*}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/database/db/tests/access/external_view_outcome.rs an_unlanded_add_view_recovers_after_both_outcome_paths_fail, an_unlanded_refresh_recovers_after_both_outcome_paths_fail, a_landed_add_view_recovers_after_both_outcome_paths_fail, a_landed_refresh_recovers_after_both_outcome_paths_fail, view_maintenance_leaves_a_live_action_batch_alone; crates/database/db/tests/txn/view_statement.rs an_explicit_refresh_waits_for_an_owned_recovery_batch, recovery_does_not_publish_completion_for_a_retired_live_refresh; crates/database/db/tests/database/action.rs a_public_refresh_registration_waits_for_an_owned_recovery_batch; crates/database/db/tests/view/cache_replace.rs registering_a_refresh_rechecks_a_live_owner_on_retry; crates/database/db/src/database/action/view_outcome.rs a_live_owner_keeps_reconcile_busy_and_leaves_the_batch; crates/database/db/src/database/action/view_recovery.rs a_live_owner_that_appears_during_recovery_keeps_the_batch_owed, a_retired_no_attempt_batch_without_an_action_record_acknowledges, a_no_attempt_batch_that_still_owns_its_action_key_errors, a_replacement_owner_does_not_restore_completed_events_for_a_retired_batch, a_retired_batch_keeps_a_replacements_action_and_drops_landed_cleanup, a_landed_retired_batch_does_not_park_its_cleanup, a_retired_unattempted_batch_acknowledges_under_a_replacement_record",
},
Property {
    family: "Durable view action outcome recovery",
    name: "INV_ReplacementUntouched / INV_LandedCleanupDropped / INV_FailedCleanupParked / INV_RetireFreesOwner / INV_RetiredLanded / INV_RetiredAckUnowned",
    axis: Tla,
    anchor: "crates/database/db/src/database/action.rs retire_active_refresh, retire_root_refresh; crates/database/db/src/database/action/view_recovery.rs batch_owns_action, acknowledge_view_action_batch; crates/database/db/src/database/action/view_outcome.rs reconcile_view_action_batch, restore_completed_view_actions, view_batch_is_retired",
    model_ref: "MC_ViewRetiredBatch_{Green,Red_KeepOwner,Red_Settle,Red_DropCleanup,Red_ParkLanded,Red_RetireUnlanded,Red_AckOwned}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/database/db/src/database/action/view_recovery.rs a_retired_batch_keeps_a_replacements_action_and_drops_landed_cleanup, a_landed_retired_batch_does_not_park_its_cleanup, a_retired_unattempted_batch_acknowledges_under_a_replacement_record, a_retired_no_attempt_batch_without_an_action_record_acknowledges, a_no_attempt_batch_that_still_owns_its_action_key_errors, a_replacement_owner_does_not_restore_completed_events_for_a_retired_batch; crates/database/db/tests/view/cache_replace.rs deleting_the_last_view_version_frees_the_root_owner_key_for_a_readded_view",
},
Property {
    family: "Durable view action outcome recovery",
    name: "ViewRetiredBatch.retired_batch_never_settles_replacement / ack_preserves_replacement / failed_cleanup_is_parked / landed_cleanup_is_dropped / retired_no_attempt_reaches_ack",
    axis: Lean,
    anchor: "crates/database/db/src/database/action.rs retire_active_refresh, retire_root_refresh; crates/database/db/src/database/action/view_recovery.rs batch_owns_action, acknowledge_view_action_batch; crates/database/db/src/database/action/view_outcome.rs reconcile_view_action_batch, restore_completed_view_actions",
    model_ref: "ViewRetiredBatch.retired_batch_never_settles_replacement / ViewRetiredBatch.ack_preserves_replacement / ViewRetiredBatch.failed_cleanup_is_parked / ViewRetiredBatch.landed_cleanup_is_dropped / ViewRetiredBatch.retired_no_attempt_reaches_ack",
    tiers: &[Contract],
    bound_by: "crates/database/db/src/database/action/view_recovery.rs a_retired_batch_keeps_a_replacements_action_and_drops_landed_cleanup, a_landed_retired_batch_does_not_park_its_cleanup, a_retired_unattempted_batch_acknowledges_under_a_replacement_record, a_retired_no_attempt_batch_without_an_action_record_acknowledges, a_no_attempt_batch_that_still_owns_its_action_key_errors, a_replacement_owner_does_not_restore_completed_events_for_a_retired_batch; crates/database/db/tests/view/cache_replace.rs deleting_the_last_view_version_frees_the_root_owner_key_for_a_readded_view",
},
];