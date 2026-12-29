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
        // dropped; an ineligible pusher pushes nothing.
        family: "View push",
        name: "INV_OwnItems / INV_ItemsAccounted / INV_OnlyValid / INV_TakenIsSaved / INV_HistoryAsked / PushOnlyEligible / PROP_StagedResolves: a version is admitted only with all its own items, every fetched item is recorded under its version's d/vt/ marker, no invalid item is stored, a push is answered as taken only once its version is admitted or staged, one whose history is missing is admitted only after the peers were asked for it, and a staged version is eventually admitted or dropped, a pusher on which the view is no longer eligible pushing nothing and answering that it does not serve the group",
        axis: Tla,
        anchor: "crates/database/p2p/src/message/pushlog.rs PushLogRequest; crates/database/p2p/src/message/view_push.rs ViewPush::of_version, ViewPush::header_only; crates/database/db/src/view/push.rs DB::queue_view_versions, DB::view_versions_send, DB::view_push_arrival; crates/surfaces/p2p-adapter/src/view_push/sender.rs ViewPusher::send; crates/surfaces/p2p-adapter/src/view_push/receiver.rs ViewPushReceiver::receive, receive_broadcast; crates/surfaces/p2p-adapter/src/view_push/intake.rs PushIntake::take, PushIntake::ancestors, PushIntake::round, PushIntake::take_served; crates/surfaces/p2p-adapter/src/view_push/group.rs fetch_page; crates/database/views/src/sync/staging.rs stage_version, record_staged_items, Staged::whole, drop_staged; crates/database/views/src/sync/admit.rs admit_versions, held_everywhere",
        model_ref: "MC_ViewPush_{Green,Green_Invalid,Green_History,Red_Borrow,Red_Retry,Red_AdmitEarly,Red_NoRecord,Red_InvalidStored,Red_InvalidRetried,Red_MovedOnKept,Red_IneligibleSilent,Red_PushIneligible,Red_TakenUnsaved,Red_HistoryUnasked}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/message/view_push.rs a_push_carries_every_item_within_the_budget_and_none_past_it; crates/database/db/tests/view/pushed_admission.rs a_staged_version_is_not_served_until_every_item_is_local, a_dropped_staged_version_leaves_nothing_and_records_no_more_items, a_whole_push_is_staged_only_when_its_history_is_missing, a_version_a_policy_refuses_meanwhile_is_not_reported_as_taken",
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
];
