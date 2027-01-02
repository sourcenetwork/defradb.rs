use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p-adapter";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // An explicit document sync is complete only once every document it
        // asked for has merged: merge reports repeat (the merge handler and
        // the replication loop both report a merge, and a second peer's copy
        // of a held head is reported too), so it keeps the set of documents
        // reported rather than a count of reports. A peer's answer whose
        // every head of a document is merged here already reports that
        // document, so it does not hold the sync. It asks for documents,
        // not heads, so it does not wait for a second peer's other head. A
        // timeout drains queued reports before identifying unconfirmed IDs.
        family: "Document sync completion",
        name: "INV_CompleteMeansEveryDocMerged / INV_DoneOnceEveryDocReported / INV_NoWaitOnceEveryAnswerHandled / INV_OutcomeNamesMissing / INV_LossNeedsEveryReport: a sync that returns before its timeouts has every asked document merged, one that has read a report of each waits no longer, a document already merged here does not keep it waiting, and the outcome names exactly the requested IDs without a consumed or queued report, and after a lost report success requires confirmation of every requested ID",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/doc_sync/sync.rs sync_documents, sync_documents_tracked, finish_reports; crates/surfaces/p2p-adapter/src/operations.rs DocSyncOutcome; crates/surfaces/p2p-adapter/src/replication_events.rs publish_replication_result; crates/database/p2p/src/sync/coordinator/event_handler/doc_sync.rs SyncCoordinator::handle_doc_sync_reply; crates/database/p2p/src/sync/head_provider.rs DocumentHeadProvider::get_document_heads; crates/database/db/src/merge/merge_handler/composite.rs process_composite_delta; crates/database/p2p/src/sync/replication/handlers.rs process_event; crates/surfaces/p2p-adapter/src/pinc.rs PincP2PAdapter::sync_documents",
        model_ref: "MC_DocSyncCompletion_{Green,Green_OnePeer,Green_Held,Green_Loss,Red_CountReports,Red_CountPerPeer,Red_AnyDoc,Red_HeldUnreported,Red_RefusedReport,Red_PeerHeadWitness,Red_OkAfterTimeoutWitness,Red_EmptyMissing,Red_SkipDrain,Red_IgnoreLoss}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/src/doc_sync/sync.rs a_merge_reported_twice_counts_as_one_document, partial_merge_reports_only_the_missing_document, an_answer_without_reports_leaves_every_requested_document_missing, queued_reports_can_confirm_a_sync_even_after_overflow, dropped_confirmation_refuses_a_partial_sync; crates/database/p2p/tests/unit/doc_sync_held.rs a_reply_with_every_head_merged_reports_the_document, a_head_owned_by_another_document_does_not_report_this_document; crates/database/db/tests/merge/merge_handler_tests.rs remote_composite_merge_rejects_immutable_field_change",
    },
    Property {
        family: "Document sync completion",
        name: "uncertain / drain: queued reports confirm requested IDs and overflow precludes an incomplete result",
        axis: Lean,
        anchor: "crates/surfaces/p2p-adapter/src/doc_sync/sync.rs finish_reports",
        model_ref: "DocSyncReports (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/src/doc_sync/sync.rs queued_reports_can_confirm_a_sync_even_after_overflow, dropped_confirmation_refuses_a_partial_sync",
    },
];
