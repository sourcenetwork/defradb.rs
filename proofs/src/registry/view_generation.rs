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
        anchor: "crates/database/db/src/view/ops.rs DB::refresh_views; crates/database/db/src/view/paged.rs DB::view_output; crates/database/db/src/view/paged.rs DB::paged_refresh; crates/database/views/src/generation/build.rs complete_build, activate; crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version",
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
        anchor: "crates/database/views/src/generation/build.rs write_page, complete_build; crates/database/views/src/generation/sweep.rs sweep_page; crates/database/db/src/view/sweep.rs ViewSweepDrive; crates/database/db/src/view/paged.rs DB::view_output",
        model_ref: "MC_ViewGeneration_{Green,Green_Activate,Green_Storage,Red_PageNoCheck,Red_DrainNoCheck,Red_SweepBuilding,Red_SweepKeepsCounters,Red_SweepKeepsSplit}.cfg",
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
        // A refresh returns its own build's result; the action record cannot
        // stand in for it, as the next build replaces the record.
        family: "View generations",
        name: "PROP_RefreshTold: a refresh reports success only when the build it waited for is served, and an error when that build failed, was abandoned or outlived the caller's deadline",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::refresh_views",
        model_ref: "MC_ViewGeneration_{Green_All,Green_Fail,Green_FailQueued,Green_Truncate,Red_ToldFailedOk,Red_ToldAbandonedOk,Red_ToldTimeoutOk,Red_ToldEarly}.cfg",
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
        anchor: "crates/database/db/src/collection/ops/truncate/all.rs truncate_metadata_in; crates/database/views/src/generation/build.rs truncate, complete_build; crates/database/db/src/view/ops.rs DB::refresh_views",
        model_ref: "MC_ViewGeneration_{Green_Truncate,Red_MarkNever,Red_MarkAtStart,Red_TruncDiscard,Red_DrainServingOnly}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The REFRESH_DATASTORE record lives exactly as long as its build, and
        // a failed build's until the next build starts or none is needed.
        family: "View generations",
        name: "INV_RecordIffBuilding / INV_FailureListed: a build's action record is IN_PROGRESS exactly while h/vg/ names it as building, and ERRORED exactly while the view's last build is a failed one",
        axis: Tla,
        anchor: "crates/database/db/src/database/action.rs register_action_with_subject, complete_action, fail_action",
        model_ref: "MC_ViewGeneration_{Green,Green_Fail,Green_FailCleared,Green_FailQueued,Red_KeepRecord,Red_FailKeepsOther,Red_FailNeverCleared}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Plain rows and view blocks are built apart, so a change between them
        // builds again. Each version has its own setting; an activation goes by
        // the new one's.
        family: "View generations",
        name: "INV_TreesLive / INV_FormFollowsStorage: only a served or building generation has a live view-level tree root, a build has one exactly under Materialized, and once nothing is left to build a stored view serves its output in the form its storage asks for",
        axis: Tla,
        anchor: "crates/database/db/src/definition/patch/in_place.rs DB::update_version_in_place; crates/database/db/src/view/activation.rs DB::activate_view_generation; crates/database/db/src/view/builds.rs DB::owed_view_builds; crates/database/views/src/generation/build.rs change_form, owes_build; crates/database/views/src/tree/root_key.rs serves_form",
        model_ref: "MC_ViewGeneration_{Green_Storage,Green_StorageBack,Green_StorageTruncated,Green_ActivateStorage,Red_TreeEveryStorage,Red_StorageAnyForm}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/view/view_tree.rs patching_the_storage_builds_the_view_in_its_form, an_activated_version_is_built_in_its_form",
    },
    Property {
        // Versions of one view can differ in storage, so an activation can
        // change both at once; patching an inactive version only saves it.
        family: "View generations",
        name: "INV_OnDemandLive / INV_ServesActive / INV_OnDemandMarkOwn: an activation goes by the storage of the version it activates, so an OnDemand one runs live at once and a stored one is served or being built, and a patch of a truncated stored view to OnDemand runs it live at once",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version; crates/database/db/src/definition/patch/mod.rs patch_collection",
        model_ref: "MC_ViewGeneration_{Green_Storage,Green_ActivateStorage,Green_ActivateTruncated,Green_FailCleared,Red_ActivateOldStorage,Red_ActivateNoBuild,Red_InactivePatch,Red_PatchKeepsMark}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Nothing served does not say why: a view that was OnDemand runs live
        // until it is built, and a new one returns nothing, so the record
        // remembers which it is.
        family: "View generations",
        name: "PROP_LiveUntilBuilt / PROP_NothingUntilBuilt / INV_NewViewNotLive: a view that ran live goes on doing so until its first stored output is built or a truncate empties it, and a view that never ran live returns nothing before its first build completes",
        axis: Tla,
        anchor: "crates/database/views/src/generation/build.rs activate, run_live_until_built, complete_build, truncate; crates/database/views/src/generation/switch.rs complete_switch; crates/database/views/src/generation/record.rs runs_live; crates/database/db/src/view/activation.rs serves_on_demand, DB::activate_view_generation, DB::activate_new_view_version; crates/engine/query/src/runner/live_views.rs live_views; crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info",
        model_ref: "MC_ViewGeneration_{Green_Activate,Green_Storage,Green_ActivateStorage,Green_ActivateTruncated,Green_FailCleared,Red_PatchDropsLive,Red_ActivateDropsLive,Red_AlwaysLive}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/view/settings/live_until_built.rs",
    },
    Property {
        // The record's yes-or-no facts share its first byte.
        family: "View generations",
        name: "decode_encode / encode_injective / decode_none_iff / old_record_not_live / red_shared_bit",
        axis: Lean,
        anchor: "crates/database/views/src/generation/record.rs GenerationRecord::encode, GenerationRecord::decode",
        model_ref: "ViewGenerationRecord (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/views/tests/generation.rs every_record_reads_back_as_written",
    },
    Property {
        // A build is asked for in one transaction and started in another, and
        // a storage patch may commit between or beside them.
        family: "View generations",
        name: "INV_TreeFollowsSetting / INV_OutputFollowsTree: a build's generation keeps a view-level tree exactly when the view's storage says so, whenever a patch of the storage lands around the build's start, and its output is written in the form that goes with the tree",
        axis: Tla,
        anchor: "crates/database/views/src/tree/root_key.rs start_active; crates/database/views/src/generation/build.rs change_form; crates/database/db/src/view/paged.rs DB::start_builds, DB::view_output; crates/database/db/src/view/switch.rs DB::start_view_switch; crates/database/db/src/definition/patch/in_place.rs DB::update_version_in_place",
        model_ref: "MC_ViewBuildStorage_{Green,Red_SettingAtRequest,Red_NoValidation,Red_PatchKeeps,Red_WriteAtRequest}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/view/view_tree.rs a_build_starts_its_tree_under_the_storage_the_view_has_by_then",
    },
    Property {
        // An All-scope build reads its source in docID order through an index
        // the node adds with the view, and adds again when it is missing.
        family: "View generations",
        name: "INV_OnePage / INV_AllOrNothing / INV_ValidAccepted / INV_OneIndex: an All-scope build never holds its whole input in memory, the view and its _docID index commit together, no valid view is refused over the index, and two adds at once leave one index",
        axis: Tla,
        anchor: "crates/database/db/src/view/client/mod.rs DbTransactionRegistry::add_view; crates/database/db/src/index/create.rs DB::stage_index_definition; crates/database/db/src/chunk/user_writes.rs ensure_admin_changeable",
        model_ref: "MC_ViewDocIdIndex_{Green,Red_SortOnFail,Red_SortOnMissing,Red_TwoTxns,Red_SourceRefuses,Red_AddUnchecked}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A build waits for the index's fill, fails with it, and a later build
        // replaces the failed index, whose entries writers stopped updating.
        family: "View generations",
        name: "INV_BuildComplete / INV_FreshTry / PROP_BuildEnds: a build through the _docID index misses no document, each build gets a new try at a failed fill, and none waits forever",
        axis: Tla,
        anchor: "crates/database/db/src/view/paged.rs DB::view_output; crates/database/db/src/index/backfill.rs DB::backfill_index, record_backfill_failure; crates/database/db/src/collection/index_status.rs",
        model_ref: "MC_ViewDocIdIndex_{Green,Green_Live,Red_ResumeFailed,Red_NeverRetry,Red_NoWait,Red_PageNoCheck,Red_WaitForever}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // AddView and RefreshViews build nothing inside the caller's
        // transaction: the commit writes the build actions and hands the
        // builds over, and a discarded transaction leaves nothing behind.
        family: "View generations",
        name: "INV_NoBuildInTxn / INV_DiscardLeavesNothing / INV_ActionOnlyCommitted / INV_VisibleActionOwned / INV_SwitchNotFailed / INV_SwitchKept / PROP_CommittedBuilds: a stored view is built only after the transaction that adds or refreshes it commits, a discarded one starts no build and leaves no action, a build whose registration fails is listed ERRORED while a running view-only switch keeps its action, a restart goes on with a running switch, and every build a commit asked for completes or is listed failed, across a restart too",
        axis: Tla,
        anchor: "crates/database/db/src/txn/registry/views.rs refresh_views_in_txn, add_view_attempt; crates/database/db/src/view/builds.rs DB::build_views_on_commit, DB::run_view_builds, DB::fail_unregistered_builds, DB::owed_view_builds; crates/database/db/src/database/action/view_recovery/drive.rs DB::settle_leftover_view_batches; crates/database/db/src/database/action.rs stage_view_refresh, fail_unregistered_build_record, has_unstarted_build_record, is_switch_record; crates/database/db/src/view/switch.rs DB::start_view_switch, DB::split_by_role, DB::resumes_switch",
        model_ref: "MC_ViewTxnBuildStart_{Green,Red_StartOnStatement,Red_ActionOnStatement,Red_DropAsks,Red_FailedStaysInProgress,Red_NoRestartPickUp,Red_FailsRunningSwitch,Red_RestartReplacesSwitch,Red_StartBeforeSettled}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/txn/view_statement.rs a_build_whose_registration_fails_is_listed_errored, a_committed_refresh_nobody_started_is_built_after_a_restart, a_build_a_stop_ended_is_built_after_a_restart, a_failed_registration_leaves_a_running_switch_listed, a_restart_leaves_a_running_switch_listed, a_restart_runs_the_refresh_that_replaces_a_switch",
    },
    Property {
        // A batch of builds switches together, or fails and ends every build
        // it started.
        family: "View generations",
        name: "INV_NoneLeftBuilding / INV_OthersKept / INV_SwitchTogether: a batch of view builds switches together, or ends every build it started and leaves a replacement alone",
        axis: Tla,
        anchor: "crates/database/db/src/view/paged.rs DB::paged_refresh, DB::run_builds, DB::fail_builds, DB::switch_builds; crates/database/views/src/generation/build.rs fail_build",
        model_ref: "MC_ViewBuildBatch_{Green,Red_FailedOnly,Red_SwitchForgets,Red_NoOwnerCheck}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/view/ops.rs a_failed_build_leaves_no_view_of_its_batch_building",
    },
    Property {
        // The views one commit leaves owing a build are built and switched
        // one by one, so a build that fails holds no other view back.
        family: "View generations",
        name: "INV_WorkingViewsServed / PROP_AllEnd: every owed build ends, and each view whose build works serves its new output whatever happened to the others",
        axis: Tla,
        anchor: "crates/database/db/src/view/builds.rs DB::build_owed_views_after, DB::build_views",
        model_ref: "MC_ViewOwedBuilds_{Green,Red_OneBatch}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // An activation owes a build of its own definition, whatever else
        // runs and whether or not that definition is the truncated one served,
        // and one that comes back to the definition being built starts over.
        family: "View generations",
        name: "INV_BuildingIsActive / INV_BuildingRuns / PROP_ActivationEndsTruncation: the build the record names runs and is of the active definition, though the user leaves that definition and comes back to it, and activating a stored version of a truncated view builds it",
        axis: Tla,
        anchor: "crates/database/views/src/generation/build.rs owes_build, activate",
        model_ref: "MC_ViewGeneration_{Green_Activate,Green_ActivateTruncated,Green_Reactivate,Red_OwesNoneRuns,Red_OwesNotServed,Red_ReactivateKeepsBuild}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View generations",
        name: "write_readable / keep_readable / keep_same / run_readable: a refresh that keeps a version serves the items stored with it, so the view can always be read",
        axis: Lean,
        anchor: "crates/database/views/src/single/page.rs Target::write_group; crates/database/views/src/single/winner.rs read_served",
        model_ref: "ViewKeptOutput (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View generations",
        name: "by_heads_fresh / rows_fresh: a refresh of a view over a @dagless collection, stored as rows, shows every update",
        axis: Lean,
        anchor: "crates/database/db/src/view/output.rs DB::build_output; crates/database/views/src/grouping/mod.rs ungrouped_source; crates/database/db/src/view/member_heads.rs StoreHeads::read; crates/database/views/src/single/page.rs Target::write_group",
        model_ref: "ViewDaglessSource (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/dagless/query.rs a_stored_view_shows_updates_after_a_refresh",
    },
];
