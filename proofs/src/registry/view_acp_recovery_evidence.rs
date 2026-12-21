use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "acp, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View ACP recovery evidence",
        name: "INV_OnlyAttributedCleanup / INV_ExactAuthority / INV_InFlightRetainsClaim: attribution and authority precede cleanup, and a journaled provider would retain its claim until the outcome is known",
        axis: Tla,
        anchor: "crates/database/db/src/database/action/view_recovery.rs ViewCleanupCheckpoint; crates/database/db/src/txn/mod.rs OwedAcpRegistration::run_keeping_prefix; crates/engine/acp/src/dac.rs DocumentACP::register_view_objects, DocumentACP::undo_attributed_view_registration, DocumentACP::command_authority; crates/engine/acp/src/outbox/journal.rs OwedJournal::outcome",
        model_ref: "MC_ViewAcpRecoveryEvidence_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/external_view_cleanup.rs a_refused_view_registration_does_not_undo_a_same_actor_registration_from_a_twin",
    },
    Property {
        family: "View ACP recovery evidence",
        name: "submissionNeedsBoth / unknownKeepsClaim: a cleanup receipt and exact authority are independent facts",
        axis: Lean,
        anchor: "crates/engine/acp/src/object_registration.rs ViewRegistrationAnswer; crates/engine/acp/src/dac.rs DocumentACP::command_authority; crates/engine/acp/src/outbox/journal.rs RequestOutcome",
        model_ref: "ViewAcpRecoveryEvidence.submissionNeedsBoth / ViewAcpRecoveryEvidence.unknownKeepsClaim",
        tiers: &[Boundary],
        bound_by: "",
    },
];
