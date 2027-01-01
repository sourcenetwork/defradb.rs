use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "views, db, pinc, p2p-adapter (view pull and staging, #3647 stage 3, #4707)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A pull holds one batch of blocks and the version the walk is in,
        // never whatever the peer cares to send.
        family: "View pull and staging",
        name: "no_entry_of_a_passed_group / keep_loses_nothing_of_a_live_group / only_the_walks_group_is_held / batch_splits / batch_makes_progress / batch_is_bounded / refusals_are_bounded / request_reads_are_bounded / waiting_is_bounded / red_waiting_grows: letting go of a group the walk has passed loses no version that could become whole, only the walk's own group stays held, and blocks are taken in batches that skip and repeat nothing, always progress, and exceed the limit by less than one reply; what a pull keeps of refused blocks and what one request makes the answering node read are bounded the same way, and no more than one batch waits for a header the peer does not send",
        axis: Lean,
        anchor: "crates/database/views/src/sync/received.rs Assembly::pass, Assembly::entries, Assembly::refused_too_much, Assembly::not_sent; crates/database/pinc/src/prolly_pull/pull.rs Pull::fetch_within; crates/database/views/src/sync/answer.rs served_blocks; crates/surfaces/p2p-adapter/src/view_pull/puller.rs Run",
        model_ref: "ViewPullWindow (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // What a peer names as history is looked at only up to a limit, and
        // stopping there never makes a node drop a version.
        family: "View pull and staging",
        name: "named_within / none_lost / nothing_left / left_is_outranked / looks_bounded / yes_is_right / more_keeps_yes / straight_history_found / not_followed / code_limits: a version names a limited number of previous ones and loses none of the others, which it outranks; a comparison looks at a limited number of them, never says a version follows another when it does not, and finds an honest history the limit covers",
        axis: Lean,
        anchor: "crates/database/views/src/sync/ancestry.rs Headers::is_ancestor; crates/database/views/src/single/page.rs Target::write_group; crates/foundation/defra-core/src/view_block/header.rs GroupHeader::MAX_PARENTS",
        model_ref: "ViewHistoryLimits (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A policy or a scope that commits while a pull runs stops it at that
        // commit: each page reads the definitions in its own transaction.
        family: "View pull and staging",
        name: "INV_NothingTakenRefused / INV_StagedKept: no page of a pull and no staged version is saved once this node's own definitions refuse the view, and a staged version refused meanwhile is kept until it can be saved",
        axis: Tla,
        anchor: "crates/database/db/src/view/pull.rs DB::view_pull_local, DB::admit_view_versions; crates/database/db/src/view/sync_eligibility.rs DB::view_take_refusal_in; crates/surfaces/p2p-adapter/src/view_push/intake.rs PushIntake::fetch_step",
        model_ref: "MC_ViewPageCheck_{Green,Green_Staged,Red_LookAtStart,Red_NoValidation,Red_Forgotten}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // One group, one pull at a time, two responders whose trees move
        // between the answer and the fetches. Admission needs the header and
        // every item. A pull holds what it fetched in memory until admission;
        // the staging markers and their reclaim are the push's and the
        // switch's (#4711, #4708).
        family: "View pull and staging",
        name: "AdmittedComplete / StagedExact / ItemsAccounted / AncestorHeaderKept / OnlyValidStored: no partial version is a head, reclaim never drops an admitted version's items and keeps an ancestor's header, the staged count equals the marker keys, and nothing invalid is stored",
        axis: Tla,
        anchor: "crates/database/views/src/sync/received.rs Assembly::blocks, Assembly::complete; crates/database/views/src/sync/admit.rs admit_versions",
        model_ref: "MC_ViewPull_{Green,Green_Pushed,Green_Deferred,Green_Fail,Green_Maintain,Green_BadCopy,Red_Unchecked,Red_PartialAdmit,Red_ReclaimUnvalidated,Red_DropAncestorHeader,Red_StagedBlind,Red_ItemsUnrecorded}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Answers come from the responder's serving tree as a snapshot; a
        // sync pull never acts on absence; a full pull switches only when
        // every snapshot entry is admitted or superseded in its generation.
        family: "View pull and staging",
        name: "SyncNoAbsence / FullPullComplete / SwitchFromServedTree / AbandonedFrozen / GenDefPure: a sync pull never removes on absence, a full pull switches only complete and from a served tree, and an abandoned generation takes no admission",
        axis: Tla,
        anchor: "crates/database/views/src/sync/answer.rs pull_answer; crates/database/views/src/sync/received.rs Assembly::entries; crates/surfaces/p2p-adapter/src/view_pull/puller.rs ViewPuller::sync; crates/database/views/src/sync/target.rs pull_target",
        model_ref: "MC_ViewPull_{Green,Green_Pushed,Green_Deferred,Green_Fail,Red_ActOnAbsence,Red_CompleteOnWalk,Red_AnswerFromBuilding,Red_NoGenCheck}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Records two design errors in #3647 with their fixes as GREEN: the
        // ancestry walk fetches the headers a view-only peer lacks, and the
        // ancestor reclaim case needs ancestry in every live generation. History
        // nobody can supply ends the walk instead of holding the version back;
        // an ancestor can then stay a head, but is never the one served.
        family: "View pull and staging",
        name: "NoLaggingHead / AncestorNeverServed / SwitchCompletes: no head is an ancestor of another head unless the history between them is invalid or unavailable, an ancestor is never served, and with the existence check's exception every building generation eventually serves",
        axis: Tla,
        anchor: "crates/database/views/src/sync/ancestry.rs Headers::is_ancestor, missing_ancestors; crates/database/views/src/sync/admit.rs admit_versions",
        model_ref: "MC_ViewPull_{Green,Green_Pushed,Green_Deferred,Green_Live,Green_BadHistory,Green_NoHistory,Red_AsWritten_LocalWalk,Red_NoException,Red_AsWritten_AncAnyGen,Red_WaitForHistory}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A staged version lives as long as the push, call or switch bringing
        // it in; no clock clears it. A push lets go only once its pusher
        // itself answered, since it was acknowledged and is not sent again.
        family: "View pull and staging",
        name: "PushNotGivenUp / OwnersMarked / StagedEnds: a pushed version is never given up while its pusher can supply it, only staged versions have owners, and a version no peer can supply does not stay staged for good, a broadcast's included, which lets go without waiting for its sender",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/receive_gate.rs; crates/database/views/src/sync/staging.rs stage_version; crates/surfaces/p2p-adapter/src/view_push/intake.rs PushIntake::peers, PushIntake::fetch_step",
        model_ref: "MC_ViewPull_{Green,Green_Pushed,Green_Deferred,Green_Offline,Green_Ends,Green_Ends_Calls,Green_Broadcast,Green_Ends_Broadcast,Red_OfflineCounts,Red_BroadcastWaits,Red_EndDropsAll,Red_DropWhilePulled,Red_NeverDropped,Red_RestartKeeps,Red_BadCopyServes}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
