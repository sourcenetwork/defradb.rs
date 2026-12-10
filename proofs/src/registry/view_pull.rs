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
        name: "AdmittedComplete / StagedExact / ItemsAccounted / AncestorHeaderKept: no partial version is a head, reclaim never drops an admitted version's items and keeps an ancestor's header, and the staged count equals the marker keys",
        axis: Tla,
        anchor: "crates/database/p2p/src/message/car.rs CarFetchRequest::selective_blocks; crates/database/p2p/src/sync/receive_gate.rs",
        model_ref: "MC_ViewPull_{Green,Green_Fail,Green_Maintain,Red_PartialAdmit,Red_ReclaimUnvalidated,Red_DropAncestorHeader,Red_StagedBlind,Red_ItemsUnrecorded}.cfg",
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
        model_ref: "MC_ViewPull_{Green,Green_Fail,Red_ActOnAbsence,Red_CompleteOnWalk,Red_AnswerFromBuilding,Red_NoGenCheck}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Records two design errors in #3647 with their fixes as GREEN: the
        // ancestry walk fetches the headers a view-only peer lacks, and the
        // ancestor reclaim case needs ancestry in every live generation.
        // Liveness assumes the staged deadline does not pass mid-pull.
        family: "View pull and staging",
        name: "NoLaggingHead / SwitchCompletes: no head is an ancestor of another head, and with the existence check's exception every building generation eventually serves",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/receive_gate.rs",
        model_ref: "MC_ViewPull_{Green,Green_Live,Red_AsWritten_LocalWalk,Red_NoException,Red_AsWritten_AncAnyGen}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
