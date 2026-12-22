use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View outcome delivery and scan progress",
        name: "INV_OncePerBus / INV_AckAfterSend / INV_LeasePrefixProgress",
        axis: Tla,
        anchor: "crates/database/db/src/database/action/view_outcome.rs DB::reconcile_view_action_batch; crates/database/db/src/database/action/view_recovery/drive.rs DB::resume_view_actions",
        model_ref: "MC_ViewOutcomeDelivery_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/view_outcome_delivery.rs embedded_recovery_reaches_a_batch_behind_four_active_leases, an_acknowledgment_failure_does_not_publish_a_second_completion",
    },
    Property {
        family: "View outcome delivery and scan progress",
        name: "sentSuppressesReplay / settledWithoutReceiptPublishes / examinedAdvances",
        axis: Lean,
        anchor: "crates/database/db/src/database/action.rs ActionExecutionLease::forget_view_delivery; crates/database/db/src/database/action/view_recovery/drive.rs DB::resume_view_actions",
        model_ref: "ViewOutcomeDelivery.sentSuppressesReplay / ViewOutcomeDelivery.settledWithoutReceiptPublishes / ViewOutcomeDelivery.examinedAdvances",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/view_outcome_delivery.rs embedded_recovery_reaches_a_batch_behind_four_active_leases, an_acknowledgment_failure_does_not_publish_a_second_completion",
    },
];
