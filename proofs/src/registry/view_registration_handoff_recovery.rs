use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "acp, db, vera";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View registration handoff recovery",
        name: "INV_RetireNeedsReceipt / LIVE_DurableHandoffRetires",
        axis: Tla,
        anchor: "crates/database/db/src/database/action/view_recovery.rs DB::recover_bound_view_registrations; crates/engine/vera/src/vera_rs/provider/bound_registration.rs VeraRsProvider::acknowledge_bound_registration",
        model_ref: "MC_ViewRegistrationHandoffRecovery_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/external_view_outcome.rs a_deleted_worker_handoff_is_retired_from_its_durable_db_receipt_after_reopen",
    },
    Property {
        family: "View registration handoff recovery",
        name: "retirementRequiresReceipt",
        axis: Lean,
        anchor: "crates/database/db/src/database/action/view_recovery.rs DB::recover_bound_view_registrations",
        model_ref: "ViewRegistrationHandoffRecovery.retirementRequiresReceipt",
        tiers: &[Boundary],
        bound_by: "",
    },
];
