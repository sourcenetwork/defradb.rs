use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "acp, db, vera";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Durable view registration obligation",
        name: "INV_RegistrationStaysOwed / INV_UnknownStaysPending / INV_CreatedIsConfirmed / INV_ExactAttempt / INV_SaveBeforeCommit",
        axis: Tla,
        anchor: "crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections, DbTransactionRegistry::add_view_attempt; crates/database/db/src/database/action/view_recovery.rs DB::checkpoint_standalone_view_cleanup, DB::retire_standalone_view_cleanup; crates/engine/acp/src/external/registration.rs ExternalDocumentAcp::register_batch_with_recovery; crates/engine/vera/src/vera_rs/provider/submission.rs VeraRsProvider::confirm_fresh_tx",
        model_ref: "MC_ViewRegistrationObligation_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/external_view_outcome.rs a_live_view_keeps_unattributed_cleanup_owed_without_a_refresh_action, explicit_view_abort_keeps_cleanup_owed_if_the_provider_cannot_undo_it; crates/engine/acp/src/external/recovery_tests.rs view_registration_recovery_uses_item_evidence_instead_of_the_failure_index",
    },
    Property {
        family: "Durable view registration obligation",
        name: "createdConfirms / unattributedStaysPending / exactSuccessfulReceipt",
        axis: Lean,
        anchor: "crates/engine/acp/src/external/registration.rs ExternalDocumentAcp::register_batch_with_recovery",
        model_ref: "ViewRegistrationObligation.createdConfirms / ViewRegistrationObligation.unattributedStaysPending / ViewRegistrationObligation.exactSuccessfulReceipt",
        tiers: &[Boundary],
        bound_by: "crates/engine/acp/src/external/recovery_tests.rs view_registration_recovery_uses_item_evidence_instead_of_the_failure_index",
    },
];
