use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str =
    "p2p, p2p-adapter, storage, db (view push and its retry marker, #3647 stage 2)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A deferred push is staged and its items fetched by position; a
        // moved-on group is taken instead, never borrowed from, and the
        // version its pusher no longer serves, sends invalid, or answers
        // that it does not serve once the view is not eligible there, is
        // dropped; an ineligible pusher pushes nothing, and a build's versions
        // are pushed once the view serves them.
        family: "View push",
        name: "INV_OwnItems / INV_ItemsAccounted / INV_OnlyValid / INV_TakenIsSaved / INV_HistoryAsked / PushOnlyEligible / PushOnlyServed / PROP_StagedResolves: a version is admitted only with all its own items, every fetched item is recorded under its version's d/vt/ marker, no invalid item is stored, a push is answered as taken only once its version is admitted or staged, one whose history is missing is admitted only after the peers were asked for it, and a staged version is eventually admitted or dropped, a pusher on which the view is no longer eligible pushing nothing and answering that it does not serve the group, and a version is pushed only once its pusher serves it",
        axis: Tla,
        anchor: "crates/database/p2p/src/message/pushlog.rs PushLogRequest; crates/database/p2p/src/message/view_push.rs ViewPush::of_version, ViewPush::header_only; crates/database/db/src/view/push.rs DB::queue_view_versions, DB::view_versions_send, DB::view_version_blocks, DB::view_push_arrival; crates/database/db/src/view/paged.rs DB::fill_groups, DB::switch_builds; crates/surfaces/p2p-adapter/src/view_push/sender.rs ViewPusher::send; crates/surfaces/p2p-adapter/src/view_push/receiver.rs ViewPushReceiver::receive, receive_broadcast; crates/surfaces/p2p-adapter/src/view_push/intake.rs PushIntake::take, PushIntake::fetch_step, PushIntake::ancestors, PushIntake::round, PushIntake::take_served; crates/surfaces/p2p-adapter/src/view_push/group.rs fetch_page; crates/database/views/src/sync/staging.rs stage_version, record_staged_items, Staged::is_whole, begin_drop; crates/database/views/src/sync/admit.rs admit_versions, admit_staged, held_everywhere",
        model_ref: "MC_ViewPush_{Green,Green_Invalid,Green_History,Red_Borrow,Red_Retry,Red_AdmitEarly,Red_NoRecord,Red_InvalidStored,Red_InvalidRetried,Red_MovedOnKept,Red_IneligibleSilent,Red_PushIneligible,Red_PushEarly,Red_TakenUnsaved,Red_HistoryUnasked}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/message/view_push.rs a_push_carries_every_item_within_the_budget_and_none_past_it; crates/database/db/tests/view/pushed_admission.rs a_staged_version_is_not_served_until_every_item_is_local, a_dropped_staged_version_leaves_nothing_and_records_no_more_items, a_whole_push_is_staged_only_when_its_history_is_missing, a_version_a_policy_refuses_meanwhile_is_not_reported_as_taken",
    },
    Property {
        // A version can have millions of items, so its drop is a chain of
        // small transactions, and everything else can happen between two.
        family: "View push",
        name: "INV_Served / INV_KeysMarked / INV_BlocksFound / INV_RecordedLocal / INV_AckedKept / INV_Prefix / INV_PageBounded / PROP_DropEnds: a staged version is dropped a page per transaction, no page deletes a block of a version that is served, a drop interrupted by a crash is found again and ends, and one decided before the version was pushed again does not touch it",
        axis: Tla,
        anchor: "crates/database/views/src/sync/staging.rs stage_version, record_staged_items, begin_drop, drop_page, unstage, still_staged; crates/database/views/src/sync/admit.rs admit_versions, admit_staged, is_head_anywhere; crates/database/views/src/single/page.rs write_group; crates/database/db/src/view/staging.rs DB::drop_view_staged, DB::finish_view_drop, DropPage",
        model_ref: "MC_ViewStagedDrop_{Green,Red_TagUnchecked,Red_MarkUnchecked,Red_HeadUnchecked,Red_BlocksUnchecked,Red_WholeUnchecked,Red_OneTransaction,Red_FromStart,Red_MarkerFirst}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/view/staged_drop.rs a_version_naming_every_output_is_dropped, a_drop_goes_page_by_page_and_a_push_stops_it, a_drop_decided_before_a_push_leaves_it, a_page_keeps_the_blocks_of_a_served_version, a_page_conflicts_with_a_block_put_since, a_version_dropped_since_it_was_seen_whole_is_not_admitted, a_large_admitted_version_leaves_no_item_keys, a_view_created_again_keeps_the_blocks",
    },
    Property {
        // The marker keeps one word for who brought a version in, where
        // ViewPull keeps a set of owners.
        family: "View push",
        name: "INV_OwedKept / PROP_BroadcastEnds: a version pushed directly is not given up while its sender is away, also when it is broadcast as well, and one only broadcast is dropped once no connected peer has it",
        axis: Tla,
        anchor: "crates/database/views/src/sync/staging.rs stage_version, StagedMarker; crates/surfaces/p2p-adapter/src/view_push/intake.rs PushIntake::peers, PushIntake::round, PushIntake::fetch_step",
        model_ref: "MC_ViewStagedOwner_{Green,Red_Downgraded,Red_AbsentIgnored,Red_BroadcastWaits}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/view/staged_drop.rs a_broadcast_does_not_undo_a_direct_push",
    },
    Property {
        family: "View push",
        name: "PROP_FetchedSoon: a peer that connects, or pushes a staged version again, ends the wait before its next fetch round, also when it does so while a round runs",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/view_push/wait.rs FetchWait; crates/surfaces/p2p-adapter/src/view_push/intake.rs PushIntake::fetch, PushIntake::spawn_fetch, PushIntake::peer_connected; crates/database/pinc/src/endpoint.rs",
        model_ref: "MC_ViewFetchWake_{Green,Red_ToldLost,Red_ConnectSilent,Red_PushSilent,Red_ReportedFirst}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/src/view_push/wait.rs a_wait_ends_when_told",
    },
    Property {
        // Refusals are final, transient failures keep the per-group marker,
        // and a replay sends every head of both generations.
        family: "View push",
        name: "INV_NothingForgotten / PROP_MarkerSettles / PROP_HeadsReachReceiver: no transient failure is forgotten, a refused push or a headless group is never retried forever, and the replicator eventually holds every current head it does not refuse",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/retry.rs run_retry_pass, spawn_failure_recorder; crates/engine/storage/src/stores/peerstore/scope_batch.rs ScopeRecord; crates/database/p2p/src/sync/receive_gate.rs ArrivalRefusal; crates/surfaces/p2p-adapter/src/view_push/refusals.rs ViewPushRefusals::record",
        model_ref: "MC_ViewPushRetry_{Green,Green_Rebuilds,Green_Invalid,Red_InvalidTransient,Red_AckClearsAll,Red_ClearOnTransient,Red_NotServedTransient,Red_ReplayFailed,Red_ServingOnly,Red_NoHeadKeeps,Green_Maintained,Red_MaintainedTransient}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // History is fetched from one peer after another, a bounded amount
        // from each, and never waited for.
        family: "View push",
        name: "INV_TakenBounded / INV_HeldBounded / INV_Compared / PROP_Admitted: a peer that forges history fills no memory and hides no other peer's, and a version is admitted without the history nobody has",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/view_pull/history.rs History::fetch_from; crates/surfaces/p2p-adapter/src/view_pull/puller.rs Run::admit, Run::ask_others; crates/surfaces/p2p-adapter/src/view_push/intake.rs PushIntake::ancestors",
        model_ref: "MC_ViewHistoryFetch_{Green,Green_Missing,Green_Long,Red_NoLimit,Red_KeepsJunk,Red_FirstPeerOnly,Red_WaitsForHistory}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The view's eligibility is read before each message, not once.
        family: "View push",
        name: "INV_AtMostOneLate: once a source has a policy, at most the page or push already on its way goes out",
        axis: Tla,
        anchor: "crates/database/db/src/view/pull.rs DB::view_pull_page; crates/surfaces/p2p-adapter/src/view_pull/source.rs ViewPullNodes::page; crates/surfaces/p2p-adapter/src/view_push/sender.rs ViewPusher::send",
        model_ref: "MC_ViewSendCheck_{Green,Red_Once}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Each sender has a share of the fetch slots, taken before a slot.
        family: "View push",
        name: "SlotsBounded / OneSenderHeldToShare / HonestFetched: a sender that answers no fetch holds its share of the slots at most, so another sender's version is always fetched",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/view_push/slots.rs FetchSlots; crates/surfaces/p2p-adapter/src/view_push/intake.rs PushIntake::fetch",
        model_ref: "MC_ViewFetchSlots_{Green,Red_NoShare,Red_SlotFirst}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
