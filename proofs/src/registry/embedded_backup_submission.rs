use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "vera-embedded";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Embedded backup submission",
        name: "ReceiverFencesOldTerm / SenderKeepsWire / UnverifiedStillOwed: route the signed submission to the certified active device and keep it owed until receipt",
        axis: Tla,
        anchor: "crates/engine/vera-embedded/src/submission.rs EmbeddedTransport::call; crates/engine/vera-embedded/src/host/submission.rs HostedNode::submit_forwarded",
        model_ref: "MC_EmbeddedBackupSubmission_{Green,Stale,Rewrite,Early}.cfg",
        tiers: &[Contract],
        bound_by: "crates/entry-points/defra-node/tests/embedded_vera/switching.rs a_backup_settles_a_forwarded_registration_without_taking_over",
    },
];
