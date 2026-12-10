use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db (#3647)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View maintenance after the commit",
        name: "INV_RebuildEquivalentAtRest / INV_RootMatchesRebuildAtRest / INV_OneGroupAtRest / INV_NotePinned / INV_RetentionKept / INV_PreviousKept / INV_PreviousIsReplaced / INV_Gauge / INV_TruncatedGenEmpty / PROP_Quiesces",
        axis: Tla,
        anchor: "crates/database/db/src/owed/page.rs run_page; crates/database/db/src/owed/log.rs first_page; crates/database/db/src/view/ops.rs DB::refresh_views; crates/database/db/src/downsample/gc.rs DB::gc_downsample_histories",
        model_ref: "MC_ViewMaintenance_{Green,Green_Fn,Green_Rebuild,Green_Live,Red_EarliestNote,Red_LatestNote,Red_CurrentState,Red_SkipGrouping,Red_UnvalidatedHead,Red_DropOnConflict,Red_RemoveAtPlan,Red_NoteOutsideTxn,Red_GcIgnoresNotes,Red_GaugeAtPlan,Red_TruncDrainBoth,Red_TruncDiscard,Red_RebuildBlind,Red_RebuildHeadOnly,Red_VersionLeaf,Red_GcIgnoresRetention,Green_RetainRebuild,Red_GcIgnoresPrevious,Red_NoCarryPrevious}.cfg",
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
];
