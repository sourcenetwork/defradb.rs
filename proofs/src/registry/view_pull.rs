use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p, db (view pull and staging, #3647 stage 2, #3726)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The pull is not written yet (#3726); the model is its contract. One
        // group, one pull at a time, two responders whose trees move between
        // the answer and the fetches. Admission needs the header and every
        // item; the reclaim page validates the marker admission deletes.
        family: "View pull and staging",
        name: "AdmittedComplete / StagedExact / ItemsAccounted / AncestorHeaderKept / OnlyValidStored: no partial version is a head, reclaim never drops an admitted version's items and keeps an ancestor's header, the staged count equals the marker keys, and nothing invalid is stored",
        axis: Tla,
        anchor: "crates/database/p2p/src/message/car.rs CarFetchRequest::selective_blocks; crates/database/p2p/src/sync/receive_gate.rs",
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
        anchor: "crates/foundation/prolly/src/tree.rs Tree::root; crates/foundation/prolly/src/diff.rs diff",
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
        anchor: "crates/database/p2p/src/sync/receive_gate.rs",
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
        anchor: "crates/database/p2p/src/sync/receive_gate.rs",
        model_ref: "MC_ViewPull_{Green,Green_Pushed,Green_Deferred,Green_Offline,Green_Ends,Green_Ends_Calls,Green_Broadcast,Green_Ends_Broadcast,Red_OfflineCounts,Red_BroadcastWaits,Red_EndDropsAll,Red_DropWhilePulled,Red_NeverDropped,Red_RestartKeeps,Red_BadCopyServes}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
