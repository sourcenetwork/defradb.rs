use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p-adapter, defra-pinc, p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // An explicit branchable collection sync asks every connected peer for
        // its heads and decides once every request has ended: Ok when some
        // peer answered with its heads, none included, else an error naming
        // why none did (no peer connected, no request sent, every answering
        // peer refused, no peer answered). An error reply is not an answer.
        family: "Branchable sync answer",
        name: "INV_OkMeansAnswered / INV_ErrorMeansNoAnswer / INV_DecidedOnceSettled / INV_CaseNamed / PROP_CallerTold: a branchable sync is Ok only when a peer answered with its heads, fails only when none did, decides only once every request ended, its error names what happened, and with every request write bounded the caller is always told",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/pinc.rs PincP2PAdapter::sync_branchable_collection, ask_branchable_peer; crates/surfaces/p2p-adapter/src/pinc/branchable_sync.rs conclude, classify, PeerAnswer, BranchableSyncError; crates/database/pinc/src/transport.rs PincTransport::ask_branchable_sync; crates/database/pinc/src/command.rs Outbound::AskAnswered; crates/database/pinc/src/requests.rs open_request",
        model_ref: "MC_BranchableSyncAnswer_{Green,Green_Live,Green_OnePeer,Green_NoPeer,Red_OkWithoutAnswer,Red_NoPeerOk,Red_RefusalCounts,Red_DecideEarly,Red_CaseUnnamed,Red_WriteUnbounded}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/src/pinc/branchable_sync.rs one_answer_with_or_without_heads_is_enough, a_sync_no_peer_answered_names_why, a_sync_no_request_reached_says_none_was_sent, a_sync_no_peer_answered_counts_who_did_not; crates/database/pinc/src/tests/request_write.rs a_request_the_peer_stops_taking_ends_at_the_write_deadline, a_slow_peer_that_keeps_taking_the_request_renews_the_write_deadline, each_part_of_a_write_the_peer_takes_renews_the_write_deadline, an_ask_taken_and_unanswered_at_shutdown_reports_no_reply; tools/integration-test/tests/testo/net/sync/branchable_answered.rs a_branchable_sync_with_no_connected_peer_fails, a_branchable_sync_a_peer_answered_with_nothing_new_succeeds, a_branchable_sync_a_peer_answered_with_no_heads_succeeds, a_branchable_sync_every_peer_refused_fails",
    },
    Property {
        // conclude's decision rule and classify's reply check, proved for
        // every list of answers: Ok exactly when some peer answered with its
        // heads; each error is told only in its own case; a reply naming
        // another request or collection answers nothing.
        family: "Branchable sync answer",
        name: "BranchableSyncAnswer.ok_iff_answered / noPeerConnected_iff / noRequestSent_means_none_sent / refused_means_a_refusal / noPeerAnswered_means_a_silent_peer / unrelated_reply_answers_nothing / refusal_is_not_an_answer / unrelated_replies_fail",
        axis: Lean,
        anchor: "crates/surfaces/p2p-adapter/src/pinc/branchable_sync.rs conclude, classify, PeerAnswer, BranchableSyncError",
        model_ref: "BranchableSyncAnswer.lean",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/src/pinc/branchable_sync.rs only_a_reply_to_this_request_answers_it, one_answer_with_or_without_heads_is_enough, a_sync_no_peer_answered_names_why",
    },
];
