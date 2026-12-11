use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "acp, db, vera";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Durable view submission binding",
        name: "INV_IntentFirst / INV_BoundBeforeSend / INV_ExactTerm / INV_HandoffFirst / INV_Lease",
        axis: Tla,
        anchor: "crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections; crates/engine/vera/src/vera_rs/provider/bound_registration.rs VeraRsProvider::send_bound_registration, VeraRsProvider::acknowledge_bound_registration",
        model_ref: "MC_ViewRegistrationBinding_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera/src/vera_rs/provider/bound_registration.rs startup_legacy_and_twin_cannot_send_a_bound_request; crates/entry-points/defra-node/tests/embedded_vera/bound_registration.rs certified_handoffs_survive_reopen_and_acknowledge_independently, a_later_term_certifies_its_own_receipt_without_changing_a_retained_execution",
    },
    Property {
        family: "Durable view submission binding",
        name: "exactAdmitted",
        axis: Lean,
        anchor: "crates/engine/vera/src/vera_rs/provider/bound_registration.rs VeraRsProvider::resolve_bound_registration",
        model_ref: "ViewRegistrationBinding.exactAdmitted",
        tiers: &[Boundary],
        bound_by: "",
    },
];
