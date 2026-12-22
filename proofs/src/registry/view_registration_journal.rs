use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "acp, db, vera";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View registration journal origin",
        name: "INV_ReleaseFirst / INV_OriginalOnly / INV_RetainReleased / LIVE_RetireAction",
        axis: Tla,
        anchor: "crates/database/db/src/database/action/view_recovery.rs DB::edit_registration_checkpoint, DB::recover_view_action_batch, DB::recover_bound_view_registrations; crates/engine/vera/src/vera_rs/provider/bound_registration.rs VeraRsProvider::confirm_bound_registration",
        model_ref: "MC_ViewRegistrationJournal_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/external_view_outcome.rs a_replaced_or_older_journal_cannot_forget_a_released_view_attempt, a_legacy_view_attempt_survives_a_miss_but_accepts_its_exact_handoff; crates/database/db/tests/access/view_checkpoint_failure.rs a_failed_registration_plan_cancellation_settles_the_action",
    },
    Property {
        family: "View registration journal origin",
        name: "unusedCanRetire / missingKeepsReleased / failedCancellationKeepsReleased",
        axis: Lean,
        anchor: "crates/database/db/src/database/action/view_recovery.rs DB::edit_registration_checkpoint, DB::recover_bound_view_registrations",
        model_ref: "ViewRegistrationJournal.unusedCanRetire / ViewRegistrationJournal.missingKeepsReleased / ViewRegistrationJournal.failedCancellationKeepsReleased",
        tiers: &[Boundary],
        bound_by: "",
    },
];
