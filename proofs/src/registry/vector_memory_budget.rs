use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vector memory budget",
        name: "INV_BudgetHolds / INV_Accounted — the vector caches of a node never hold more than its budget, and the budget's counter is exactly what they hold",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/budget.rs MemoryBudget, Charge::grow, Charge::release; crates/database/db/src/index/vector/engine/diskann/reload.rs Reload::begin, Reload::insert, Reload::finish; crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::insert_at, CodeCache::replace_charged; crates/database/db/src/index/vector/engine/diskann/record.rs MergeCodes::note; crates/database/db/src/index/vector/engine/diskann/merge.rs merge",
        model_ref: "MC_VectorMemoryBudget_Green.cfg / MC_VectorMemoryBudget_Green_Merge.cfg (GREEN) / MC_VectorMemoryBudget_Red_SplitCheck.cfg / MC_VectorMemoryBudget_Red_Leak.cfg / MC_VectorMemoryBudget_Red_StagedUncharged.cfg / MC_VectorMemoryBudget_Red_StagedKept.cfg / MC_VectorMemoryBudget_Red_StagedTwice.cfg / MC_VectorMemoryBudget_Red_StagedDelete.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_memory_budget.rs concurrent_charges_never_pass_the_limit, a_search_returns_the_same_hits_under_any_budget, a_reload_taken_over_does_not_publish; crates/database/db/tests/vector/diskann_merge_codes.rs a_merge_counts_the_codes_it_keeps_in_the_budget, a_merge_that_fails_or_is_cancelled_gives_its_room_back; crates/database/db/tests/vector/merge_codes_charge.rs a_node_written_again_is_charged_once_and_a_delete_gives_its_room_back",
    },
    Property {
        family: "Vector memory budget",
        name: "INV_FullLoad — a reload publishes every code that fits in the budget beside the codes a running merge kept before it began: the codes it replaces, missed codes, pending copies and a merge's later writes never take its room",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/reload.rs Reload::begin, Reload::stop; crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::insert_at, CodeCache::publish_pending; crates/database/db/src/index/vector/engine/diskann/pending_cache.rs PendingCache::clear_current, PendingCache::publish_if; crates/database/db/src/index/vector/engine/diskann/record.rs refresh_codes, note_code_written; crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::hold_room",
        model_ref: "MC_VectorMemoryBudget_Green.cfg / MC_VectorMemoryBudget_Green_Merge.cfg (GREEN) / MC_VectorMemoryBudget_Red_KeepOld.cfg / MC_VectorMemoryBudget_Red_MissesWhileLoading.cfg / MC_VectorMemoryBudget_Red_PendingWhileLoading.cfg / MC_VectorMemoryBudget_Red_StagedWhileLoading.cfg / MC_VectorMemoryBudget_Red_StagedSplit.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_memory_budget.rs a_reload_gets_the_room_the_old_codes_held, a_reload_stops_reading_codes_when_the_budget_is_full, a_miss_is_kept_only_with_room_and_no_reload_running; crates/database/db/tests/vector/diskann_merge_codes.rs a_merge_takes_no_room_for_its_codes_while_a_reload_runs; crates/database/db/tests/vector/merge_codes_charge.rs a_merge_takes_no_room_while_a_reload_is_beginning",
    },
    Property {
        family: "Vector memory budget",
        name: "INV_OwnWritesNotFromCache — a merge remembers every node it wrote a code for, the ones the budget refused room for too, so it never reads the shared cache's older code for one",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/record.rs MergeCodes::note, written_code, cache_for",
        model_ref: "MC_VectorMemoryBudget_Green_Merge.cfg (GREEN) / MC_VectorMemoryBudget_Red_ForgetRefused.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_merge_codes.rs a_merge_without_room_for_the_codes_it_writes_writes_the_same_graph",
    },
    Property {
        family: "Vector memory budget",
        name: "INV_ClaimLostOnlyToNewer / INV_NoTakeAfterLoss / INV_NoClaimClearedByStaleAbandon — for a live index only one search reloads a generation, a reload loses its claim only to a newer generation, and a stale reload neither takes a later code nor clears the newer claim",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/reload.rs Reload::begin, Reload::owned, Reload::finish; crates/database/db/src/index/vector/engine/diskann/cache.rs Claim, CodeCache::next_ticket, CodeCache::replace_charged",
        model_ref: "MC_VectorMemoryBudget_Green.cfg (GREEN) / MC_VectorMemoryBudget_Red_NoSingleFlight.cfg / MC_VectorMemoryBudget_Red_StaleFinish.cfg / MC_VectorMemoryBudget_Red_StepAfterLoss.cfg / MC_VectorMemoryBudget_Red_StaleAbandon.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_memory_budget.rs one_search_reloads_a_generation_at_a_time, a_reload_taken_over_does_not_publish",
    },
    Property {
        family: "Vector memory budget",
        name: "INV_ReleaseOnlyOld / INV_ClaimOnlyTakenByReload / INV_OldReaderLoadsNothing / INV_NewReaderReloads / INV_Accounted — once a merge has committed, the codes and misses of the generations before it give their room back; codes a reader of the newest graph uses and a running reload are left alone, and the cache still names the generation it held, so an older reader loads nothing again and a newer one loads its own",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/rebuild_task.rs commit_merge; crates/database/db/src/index/vector/index.rs release_merged_codes; crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::release_superseded; crates/database/db/src/index/vector/engine/diskann/merge.rs apply",
        model_ref: "MC_VectorMemoryBudget_Green.cfg / MC_VectorMemoryBudget_Green_Merge.cfg (GREEN) / MC_VectorMemoryBudget_Red_ReleaseCurrent.cfg / MC_VectorMemoryBudget_Red_ReleaseUncommitted.cfg / MC_VectorMemoryBudget_Red_ReleaseTakesReload.cfg / MC_VectorMemoryBudget_Red_ReleaseKeepsRoom.cfg / MC_VectorMemoryBudget_Red_ReleaseForgets.cfg / MC_VectorMemoryBudget_Red_ReleaseNamesMerged.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_code_release.rs a_release_gives_back_the_codes_and_misses_of_older_versions, a_release_keeps_the_codes_the_merge_did_not_make_old, a_release_leaves_a_running_reload_alone, a_released_version_is_not_loaded_again_and_the_next_one_is, a_released_cache_keeps_an_old_readers_misses_only; crates/database/db/tests/vector/sweep_release.rs a_sweep_releases_the_codes_its_merge_made_old, a_merge_that_conflicts_releases_nothing; crates/entry-points/defra-node/tests/vector_sweep.rs a_sweep_merge_keeps_no_codes_of_the_graph_it_replaced",
    },
    Property {
        family: "Vector memory budget",
        name: "take_within_limit / take_conserves / give_all_restores / replace_within_limit / replace_conserves / cover_reaches / settle_exact — a take or a charge replacement never passes the limit, the counter always adds up to the charges, and a cover or settle holds what it promises",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/budget.rs MemoryBudget::take, MemoryBudget::give, Charge::cover, Charge::settle, Charge::release",
        model_ref: "VectorMemoryBudget.take_within_limit / take_conserves / take_refused / give_conserves / give_all_restores / replace_within_limit / replace_conserves / cover_reaches / settle_exact / split_check_overshoots",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_memory_budget.rs a_charge_past_the_limit_is_refused_and_a_dropped_one_given_back, settling_gives_back_the_excess_or_takes_what_is_missing, concurrent_charges_never_pass_the_limit",
    },
];
