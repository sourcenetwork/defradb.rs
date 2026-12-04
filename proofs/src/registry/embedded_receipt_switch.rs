use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "vera-embedded";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A switch stops the node a submission was sent to and starts another
        // behind the same link. The transport keeps the node each submission
        // went to, so an ask the new node answers with no receipt is answered
        // as the stopped node would answer it, and the provider's wait ends at
        // once with the submission owed, instead of asking a node that never
        // took it until its deadline. A receipt the new node holds is still
        // returned.
        family: "Embedded receipt across a switch",
        name: "LIVE_Ends / INV_NoFalseStop: a receipt wait across a switch ends without an ask in the moment between the nodes, and the record never hides a receipt",
        axis: Tla,
        anchor: "crates/engine/vera-embedded/src/sent.rs Sent, record, taken_by_stopped, forget, clear; crates/engine/vera-embedded/src/submission.rs receipt, SEND, RECEIPT; crates/engine/vera-embedded/src/link.rs Link, sent, close",
        model_ref: "MC_EmbeddedReceiptSwitch_{Green,Red_NoRecord,Red_HidesReceipt}.cfg",
        tiers: &[Contract],
        bound_by: "crates/engine/vera-embedded/src/submission/tests.rs an_ask_after_a_switch_is_answered_as_the_stopped_node_that_took_the_submission, an_ask_answered_by_the_node_that_took_the_submission_waits_on, a_receipt_the_new_node_holds_is_returned_though_the_old_node_stopped; crates/engine/vera-embedded/src/sent/tests.rs a_submission_is_answered_as_stopped_once_the_node_that_took_it_stopped, the_record_keeps_the_newest_submissions_and_a_close_forgets_them; crates/entry-points/defra-node/tests/embedded_vera/switching.rs two_devices_switch_the_active_role_and_settle_what_the_backup_owed",
    },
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
