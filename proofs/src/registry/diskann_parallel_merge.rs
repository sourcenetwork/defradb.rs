use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DiskANN merge threads",
        name: "INV_SameAsSerial — walks planned ahead for a chunk of inserts and applied in order, walking again where one read a node linked before it or started from another entry point, write the records, entry point and insert count the serial merge writes within the same budget",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/parallel.rs merge_slice_on, plan_insert, apply_insert, MergeCrew::run; crates/database/db/src/index/vector/engine/diskann/record.rs CodeReads, Watch",
        model_ref: "MC_DiskAnnParallelMerge_Green.cfg (GREEN) / MC_DiskAnnParallelMerge_Red_StaleWalk.cfg, MC_DiskAnnParallelMerge_Red_StaleEntry.cfg, MC_DiskAnnParallelMerge_Red_OldOwnCode.cfg, MC_DiskAnnParallelMerge_Red_UncountedBudget.cfg, MC_DiskAnnParallelMerge_Red_OutOfOrder.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_merge_parallel.rs updates_of_nearby_nodes_merge_the_same_on_any_thread_count, an_emptied_graph_merges_the_same_on_any_thread_count, a_budget_stops_every_thread_count_at_the_same_insert",
    },
    Property {
        family: "DiskANN merge threads",
        name: "planned_eq_serial — back-edge patches worked out before any is written write the records patching in turn writes, each node being owed once",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/parallel.rs merge_slice_on; crates/database/db/src/index/vector/engine/diskann/back_edges.rs plan_back_edges, stage_patch",
        model_ref: "ParallelBackEdges.planned_eq_serial / planning_a_node_twice_loses_an_edge",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_merge_parallel.rs new_vectors_merge_the_same_on_any_thread_count",
    },
    Property {
        family: "DiskANN merge threads",
        name: "INV_ClosedHoldsNothing and INV_DroppedHoldsNothing — a close closes the store, and a drop of the database returns, only once no merge thread holds anything of it, unless it gave up after its bound; INV_ClosedHasNoTransaction and INV_FailsOnlyAfterGivingUp — after giving up, the store still never closes over the merge's transaction, and a close fails only then; ClosesEnd, DropsEnd and DroppedMergeStops — each ends a merge however long it would have run, as a dropped sweep task does",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/rebuild_task/threads.rs merge_on_threads, apply; crates/database/db/src/index/vector/merge_workers.rs MergeThreads, StopOnDrop; crates/database/db/src/database/mod.rs run_close",
        model_ref: "MC_DiskAnnMergeThreads_Green.cfg (GREEN) / MC_DiskAnnMergeThreads_Red_NoWait.cfg, MC_DiskAnnMergeThreads_Red_CountAfterOpen.cfg, MC_DiskAnnMergeThreads_Red_UncountedEarly.cfg, MC_DiskAnnMergeThreads_Red_IgnoresClose.cfg, MC_DiskAnnMergeThreads_Red_IgnoresDrop.cfg, MC_DiskAnnMergeThreads_Red_NoDropWait.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/sweep_threads.rs a_close_waits_until_no_merge_thread_holds_the_store, a_close_waits_for_a_merge_that_is_opening_its_transaction, a_dropped_sweep_stops_its_merge_threads, a_database_dropped_under_a_merge_reopens_at_once",
    },
];
