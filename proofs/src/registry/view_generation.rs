use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db (view generations, #3647 stage 1)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A completed build becomes served in one validated write; a stale
        // switch, an early switch or an abandoned build never serves.
        family: "View generations",
        name: "INV_ServingComplete / INV_AbandonedNeverServes / INV_ServesActive / PROP_ServesLastActivated: queries see only a complete generation of the active definition, and the last activated definition is eventually served",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::refresh_views, DB::build_view_cache; crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version",
        model_ref: "MC_ViewGeneration_{Green,Green_Activate,Green_Fail,Red_SwitchNoCheck,Red_SwitchEarly}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Build pages and the drain validate h/vg/, and the sweep spares the
        // served and building generations and takes their counters with them.
        family: "View generations",
        name: "INV_SweepSafe / INV_DeadGenEmpty / INV_CountsScoped: the sweep never removes a served or building generation, nothing writes into a swept one, and its counts go with it",
        axis: Tla,
        anchor: "crates/database/db/src/view/cache_replace.rs ReplaceViewCache; crates/database/db/src/view/ops.rs DB::build_view_cache",
        model_ref: "MC_ViewGeneration_{Green,Green_Activate,Green_Storage,Red_PageNoCheck,Red_DrainNoCheck,Red_SweepBuilding,Red_SweepKeepsCounters}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A refresh joins a running build; an All-scope refresh queues one
        // follow-up; every refresh returns however often refreshes come.
        family: "View generations",
        name: "INV_OneBuild / INV_RefreshFresh / PROP_RefreshReturns: one build at a time, an All-scope refresh never returns output older than its call, and refreshes return",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::refresh_views",
        model_ref: "MC_ViewGeneration_{Green_All,Green_Refreshes,Green_RefreshesAll,Red_SecondBuild,Red_Restart,Red_AllJoins}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A view truncate serves a new empty generation with the truncated
        // mark until the next build completes; the drain keeps feeding a
        // running rebuild meanwhile.
        family: "View generations",
        name: "INV_TruncatedServesEmpty / INV_MarkMeansEmpty / INV_NoLostChange: a truncated view serves an empty generation until a build completes, and no drained change is missing from the served generation",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/truncate/mod.rs; crates/database/db/src/view/ops.rs DB::refresh_views",
        model_ref: "MC_ViewGeneration_{Green_Truncate,Red_MarkNever,Red_MarkAtStart,Red_TruncDiscard,Red_DrainServingOnly}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The REFRESH_DATASTORE record lives exactly as long as its build.
        family: "View generations",
        name: "INV_RecordIffBuilding: a build's action record is IN_PROGRESS exactly while h/vg/ names it as building",
        axis: Tla,
        anchor: "crates/database/db/src/database/action.rs register_action_with_subject, complete_action, fail_action",
        model_ref: "MC_ViewGeneration_{Green,Green_Fail,Red_KeepRecord}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A storage change starts a build or drops the persisted tree.
        family: "View generations",
        name: "INV_TreesLive: live view-level tree roots are exactly the served and building generations' under Materialized",
        axis: Tla,
        anchor: "crates/database/db/src/definition/patch/mod.rs patch_collection",
        model_ref: "MC_ViewGeneration_Green_Storage.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
