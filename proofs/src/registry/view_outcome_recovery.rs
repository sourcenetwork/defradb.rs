use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Durable view action outcome recovery",
    name: "INV_NoLeaseSteal / INV_NoOverwrite / INV_LandedNotFailed / INV_VisibleBeforeEvent / INV_AckAfterEvent / INV_LiveOwnerBatchKept / LIVE_RecoveredWhenHealthy",
    axis: Tla,
    anchor: "crates/database/db/src/database/action/view_recovery.rs DB::stage_view_action_batch, DB::checkpoint_view_action_attempt, DB::recover_view_action_batch, DB::acknowledge_view_action_batch; crates/database/db/src/database/action/view_outcome.rs DB::reconcile_view_action_batch, DB::restore_completed_view_actions; crates/database/db/src/database/action.rs DB::register_action_with_subject, WriteAction::run, ActiveAction::overlaps_live_owner; crates/database/db/src/owed/task.rs DB::owed_kinds",
    model_ref: "MC_ViewOutcomeRecovery_{Green,Green_Healthy,Red_*}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/database/db/tests/access/external_view_outcome.rs an_unlanded_add_view_recovers_after_both_outcome_paths_fail, an_unlanded_refresh_recovers_after_both_outcome_paths_fail, a_landed_add_view_recovers_after_both_outcome_paths_fail, a_landed_refresh_recovers_after_both_outcome_paths_fail, view_maintenance_leaves_a_live_action_batch_alone; crates/database/db/tests/txn/view_statement.rs an_explicit_refresh_waits_for_an_owned_recovery_batch, recovery_does_not_publish_completion_for_a_retired_live_refresh; crates/database/db/tests/database/action.rs a_public_refresh_registration_waits_for_an_owned_recovery_batch; crates/database/db/tests/view/cache_replace.rs registering_a_refresh_rechecks_a_live_owner_on_retry; crates/database/db/src/database/action/view_outcome.rs a_live_owner_keeps_reconcile_busy_and_leaves_the_batch; crates/database/db/src/database/action/view_recovery.rs a_live_owner_that_appears_during_recovery_keeps_the_batch_owed",
}];
