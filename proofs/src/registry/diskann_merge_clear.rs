use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "DiskANN merge and clear",
    name: "INV_NothingSurvives / INV_NoCommitIntoClear — a merge cannot commit once a reindex or an index drop has started to clear its build, so no key it writes outlives the clear, a truncate that moves the index between two of its pages included",
    axis: Tla,
    anchor: "crates/database/db/src/index/vector/engine/diskann/merge.rs merge_plan, apply; crates/database/db/src/index/vector/store/kv.rs KvNodeStore::remove_page; crates/database/db/src/index/vector/engine/diskann/codec.rs CODEBOOK, GRAPH_STATE, TRAINED",
    model_ref: "MC_DiskAnnMergeClear_Green.cfg (GREEN) / MC_DiskAnnMergeClear_Red_NoCodebookRead.cfg / MC_DiskAnnMergeClear_Red_NoStateRead.cfg / MC_DiskAnnMergeClear_Red_StalePosition.cfg (RED)",
    tiers: &[Contract],
    bound_by: "crates/database/db/tests/vector/diskann_merge_clear.rs a_merge_under_way_when_a_clear_takes_its_first_page_does_not_commit, a_merge_that_starts_after_the_first_page_of_a_clear_does_not_commit, a_first_page_a_merge_commits_under_runs_again, a_merge_under_way_when_a_clear_reaches_the_live_build_does_not_commit, the_first_page_of_a_live_build_behind_a_retired_one_runs_again_under_a_merge, a_clear_resumed_after_a_switch_takes_the_new_build_from_its_first_page",
}, Property {
    family: "DiskANN merge and clear",
    name: "INV_ClearIsAConflict / INV_DamageIsAFailure / INV_StoppedIsAFailure — a merge that fails because a drop or a reindex of its index is clearing it is counted as a conflict, and one that fails on an index nothing is clearing, a reindex stopped at a unique index included, as a failure",
    axis: Tla,
    anchor: "crates/database/db/src/index/vector/rebuild_task.rs merge_diskann, merge_diskann_once, FailedMerge::on, holds_index, report_merge_failure; crates/database/db/src/definition/migration/reindex/owed.rs reindex_rebuilds, record_failure, retry_failed; crates/database/db/src/definition/migration/reindex/page.rs ReindexPage::step",
    model_ref: "MC_DiskAnnMergeReport_Green.cfg (GREEN) / MC_DiskAnnMergeReport_Red_OwedReadLater.cfg / MC_DiskAnnMergeReport_Red_NoOwedRead.cfg / MC_DiskAnnMergeReport_Red_NoIndexLook.cfg / MC_DiskAnnMergeReport_Red_EveryMissing.cfg / MC_DiskAnnMergeReport_Red_AnyOwed.cfg / MC_DiskAnnMergeReport_Red_CountsStopped.cfg (RED)",
    tiers: &[Contract],
    bound_by: "crates/database/db/tests/vector/sweep_overtaken.rs a_merge_of_a_healthy_index_without_its_codebook_is_a_failure, a_merge_that_meets_an_owed_reindex_is_a_conflict, a_reindex_that_finishes_before_a_merge_reports_is_still_seen_as_owed, a_merge_of_a_dropped_index_is_a_conflict, a_merge_that_meets_a_reindex_of_its_index_alone_is_a_conflict, a_merge_that_meets_a_reindex_of_another_index_is_a_failure, a_merge_that_meets_a_stopped_reindex_of_its_index_is_a_failure",
}];
