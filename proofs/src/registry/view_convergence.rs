use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db (view convergence across nodes, #3647 stage 2)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Every node serves the same head once settled, and a node holding
        // every source write serves the view over the merged sources.
        family: "View convergence",
        name: "Convergence / MergedOutput / AncestorNeverServed: settled nodes whose current versions all of them can get serve the same head, never an ancestor of another head, the view over the merged sources when a maintainer holds every write",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::build_view_cache; crates/building-blocks/crdt/src/field/lww.rs LwwField",
        model_ref: "MC_ViewConvergence_{Green_Synced,Green_SyncedLive,Green_OneWay,Green_SplitPersists,Green_ReExecute,Green_ReExecuteBoth,Green_NoHistoryPeer,Green_NoHistoryMaintainer,Red_LaggingHeadReachable,Red_StringCidOrder,Red_CoverByRootAlone,Red_ReuseAncestor,Red_AdmissionOwesNothing,Red_StaleDropAlone,Red_SettledReachable,Red_SettledReachable_OneWay,Red_SettledReachable_ReExecute,Red_SettledReachable_ReExecuteBoth,Red_SettledReachable_SplitPersists}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // An All-scope view's maintainers serve received versions without
        // running the view, and a refresh writes nothing a current head's
        // history already has.
        family: "View convergence",
        name: "Convergence / MergedOutput under All scope and user refreshes: admission owes nothing for an All-scope view, and a refresh or drain whose root a current head's history has writes nothing, so a late drain written by a node holding the whole history is never served (LateNeverServed); an All-scope view's admission never owes a drain (AllScopeAdmissionOwesNothing)",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::build_view_cache",
        model_ref: "MC_ViewConvergence_{Green_AllSynced,Green_AllOneWay,Green_AllSplit,Green_SingleRefresh,Green_ShortWalkSynced,Red_RefreshOverwrites,Red_LateDrain,Red_AllScopeAdmits,Red_SettledReachable_All}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A merge lists only heads whose read fields' writes its writer has applied.
        family: "View convergence",
        name: "MergeRanEveryHead: a version never lists a head whose values its writer never held",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::build_view_cache",
        model_ref: "MC_ViewConvergence_{Green_Synced,Green_SyncedLive,Green_OneWay,Green_SplitPersists,Green_ReExecute,Green_ReExecuteBoth,Red_NoPrecondition,Red_PreconditionBetweenHeads}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Equivalent heads are not split, covered heads are not served, and
        // an output other than the merged one shows as a split.
        family: "View convergence",
        name: "EquivalentNotSplit / CoveredNeverKept / SplitVisible / ServedStays: the covered-head rule never removes the head served before it runs",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::build_view_cache",
        model_ref: "MC_ViewConvergence_{Green_Synced,Green_SyncedLive,Green_OneWay,Green_SplitPersists,Green_ReExecute,Green_ReExecuteBoth,Green_Counter,Green_ShortWalkSynced,Red_EquivalentCountedSplit,Red_CoveredKept,Red_CoverNoBeats,Red_CounterEqualRootsHideSplit,Red_ValueLeaf,Red_SettledReachable_Counter}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Once source writes stop, maintainers stop writing versions to each
        // other: admission owes no drain for a head that already includes
        // the node's own root, and no owed drain is cut short by the bound.
        family: "View convergence",
        name: "PROP_Settles / PrioBoundUnreached / AdmissionOwesOnlyUnknown: nodes settle once writes stop; a head whose history has the node's own root owes no drain",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::build_view_cache",
        model_ref: "MC_ViewConvergence_{Green_Synced,Green_SyncedLive,Green_OneWay,Green_SplitPersists,Green_ReExecute,Green_ReExecuteBoth,Green_NoHistoryPeer,Green_NoHistoryMaintainer,Green_AllSynced,Green_AllOneWay,Green_AllSplit,Red_AdmitAnyRoot,Red_AdmitKnownRoot}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A forged or missing CID set never lets a maintainer list a head,
        // and an answered set lets it list once it has applied every write.
        family: "View convergence",
        name: "INV_ListedOnlyIfApplied / PROP_ListsOnceApplied: a leaf's CID set is used only if it hashes to the leaf, and every block must be applied",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/field_ops.rs",
        model_ref: "MC_ViewLeafSet_{Green,Red_NoHashCheck,Red_StoredNotApplied}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Leaf sets live with the member trees a node keeps, so they stay
        // bounded, and a split still closes once the writer stops, because
        // each later version replaces the heads a maintainer waits on.
        family: "View convergence",
        name: "INV_SetsBounded / PROP_SplitCloses / ListsHeldHead: a writer's sweep keeps the sets of its head and the head's parent only (every version under PreserveHistory), a maintainer lists only heads it holds, and the split closes once writes stop, except on a node missing headers when the view is not PreserveHistory",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/field_ops.rs",
        model_ref: "MC_ViewLeafSetRetention_{Green,Green_CurrentOnly,Green_Preserve,Red_History,Red_ListUnapplied,Red_StaleAnswer,Red_MissingHeaders}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
