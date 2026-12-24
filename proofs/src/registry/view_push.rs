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
        name: "INV_OwnItems / INV_ItemsAccounted / INV_OnlyValid / PushOnlyEligible / PROP_StagedResolves: a version is admitted only with all its own items, every fetched item is recorded under its version's d/vt/ marker, no invalid item is stored, and a staged version is eventually admitted or dropped, a pusher on which the view is no longer eligible pushing nothing and answering that it does not serve the group",
        axis: Tla,
        anchor: "crates/database/p2p/src/message/pushlog.rs PushLogRequest; crates/database/p2p/src/message/view_push.rs ViewPush::of_version, ViewPush::header_only; crates/database/db/src/view/push.rs DB::queue_view_versions, DB::view_versions_send, DB::view_push_arrival; crates/surfaces/p2p-adapter/src/view_push/sender.rs ViewPusher::send; crates/surfaces/p2p-adapter/src/view_push/receiver.rs ViewPushReceiver::receive, receive_broadcast",
        model_ref: "MC_ViewPush_{Green,Green_Invalid,Red_Borrow,Red_Retry,Red_AdmitEarly,Red_NoRecord,Red_InvalidStored,Red_InvalidRetried,Red_MovedOnKept,Red_IneligibleSilent,Red_PushIneligible}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/message/view_push.rs a_push_carries_every_item_within_the_budget_and_none_past_it",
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
