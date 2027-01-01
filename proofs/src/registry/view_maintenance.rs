use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db (#3647)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View maintenance after the commit",
        name: "INV_RebuildEquivalentAtRest / INV_RootMatchesRebuildAtRest / INV_OneGroupAtRest / INV_NotePinned / INV_HistoryKept / INV_Gauge / INV_TruncatedGenEmpty / PROP_Quiesces",
        axis: Tla,
        anchor: "crates/database/db/src/owed/page.rs run_page; crates/database/db/src/owed/log.rs first_page; crates/database/db/src/view/ops.rs DB::refresh_views; crates/database/db/src/downsample/gc.rs DB::gc_downsample_histories",
        model_ref: "MC_ViewMaintenance_{Green,Green_Fn,Green_Rebuild,Green_Live,Red_EarliestNote,Red_LatestNote,Red_CurrentState,Red_SkipGrouping,Red_UnvalidatedHead,Red_DropOnConflict,Red_RemoveAtPlan,Red_NoteOutsideTxn,Red_GcIgnoresNotes,Red_GaugeAtPlan,Red_TruncDrainBoth,Red_TruncDiscard,Red_RebuildBlind,Red_RebuildHeadOnly,Red_VersionLeaf,Green_RebuildGc,Green_PreserveHistory,Green_PreserveSwitch,Red_GcIgnoresRetention,Green_Follow,Green_FollowRebuild,Green_CrashRebuild,Green_CrashLive,Red_SkipStatus,Red_RebuildShownOnly}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View maintenance after the commit",
        name: "INV_WriteNeverConflictsOnView / INV_WritesConflictOnlyOnSamePart / INV_DrainNeverConflictsWithWrites / INV_AllScopeOwesNothing",
        axis: Tla,
        anchor: "crates/database/db/src/owed/note.rs owe; crates/database/db/src/owed/page.rs run_page",
        model_ref: "MC_ViewMaintenanceWrite_{Green,Red_MaintainInWrite,Red_LogRead,Red_DrainValidatesSources,Red_NoteAllScope}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Until #3856 decides which documents under a policy a view reads, a
        // view over a source with a policy is not maintained; a policy's
        // activation stops maintenance and drops the owed notes, and only a
        // build that starts after the policy is removed restarts it.
        family: "View maintenance after the commit",
        name: "INV_NoReadUnderPolicy / INV_NoOwedUnderPolicy / INV_NotMaintainedUnderPolicy / INV_RestFollows / INV_BuildFollows: the drain never reads a source while it has a policy, nothing is owed or maintained under one, and a maintained view that owes nothing reflects every write, those made while it was not maintained included",
        axis: Tla,
        anchor: "crates/database/db/src/owed/note.rs owe; crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version; crates/database/views/src/eligibility/mod.rs view_sync_eligibility",
        model_ref: "MC_ViewMaintenancePolicyGate_{Green,Red_ResumeOnRemoval,Red_KeepNotes,Red_NoteUnderPolicy,Red_BuildIgnoresPolicy}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View maintenance after the commit",
        name: "NoMemberLost",
        axis: Tla,
        anchor: "crates/database/db/src/owed/page.rs run_page",
        model_ref: "MC_ViewGroupStart_{Green,Green_Received,Red_ListUnvalidated,Red_ListWriterOnly,Red_HeadUnvalidated,Red_PageBlind,Red_IgnoreList,Red_SettledReachable,Red_SettledReachable_Received}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
