use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vector cache reclamation",
        name: "INV_IdleVictim / INV_NotSelf / INV_OldestFirst / INV_Pressure / INV_LiveRequester — codes are taken only for a live index that was refused room, only from an index that sat out the requester's last searches (however many indexes the node serves), never from the requester itself, and from the idle index searched longest ago first",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/reclamation.rs Registry::reclaim, Search::begin, Search::finish, Activity::enter, Activity::publish, Activity::idle_through, CodeCaches::evict",
        model_ref: "MC_VectorCacheVictim_Green.cfg (GREEN) / MC_VectorCacheVictim_Red_ColdOnly.cfg / MC_VectorCacheVictim_Red_NodeClock.cfg / MC_VectorCacheVictim_Red_Self.cfg / MC_VectorCacheVictim_Red_OldestFirst.cfg / MC_VectorCacheVictim_Red_NoPressure.cfg / MC_VectorCacheVictim_Red_DroppedRequester.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/reclamation_lifecycle.rs regularly_searched_indexes_keep_their_codes_under_pressure, an_index_under_pressure_never_takes_its_own_codes, the_least_recently_searched_idle_index_goes_first, pressure_is_counted_between_looks, a_dropped_index_is_not_reclaimed_and_reclaims_nothing; tools/integration-test/tests/testo/node/vector_cache_reclamation.rs a_hot_index_reclaims_room_from_an_older_cold_index",
    },
    Property {
        family: "Vector cache reclamation",
        name: "INV_NoActiveVictim / INV_SameTable / INV_ReloadKeepsClaim / INV_DroppedStaysDropped — an index searched between the idle check and the swap keeps its codes, only the table that was checked is taken, a graph refresh in progress keeps its claim, and a dropped index never gets a usable table back",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::idle, CodeCache::take, CodeCache::detach; crates/database/db/src/index/vector/engine/diskann/reclamation.rs Activity::publish, CodeCaches::evict; crates/database/db/src/index/vector/engine/diskann/reload.rs Reload::begin, Reload::finish",
        model_ref: "MC_VectorCacheReclamation_Green.cfg (GREEN) / MC_VectorCacheReclamation_Red_NoRecheck.cfg / MC_VectorCacheReclamation_Red_SameTable.cfg / MC_VectorCacheReclamation_Red_RestoreGuard.cfg / MC_VectorCacheReclamation_Red_EmptyVictim.cfg / MC_VectorCacheReclamation_Red_EmptyVictimDropped.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/reclamation_lifecycle.rs a_search_that_begins_between_the_idle_check_and_the_swap_keeps_its_codes, refresh_and_drop_do_not_publish_stale_tables",
    },
    Property {
        family: "Vector cache reclamation",
        name: "INV_ReleaseStands — codes released after a merge stay released: a take that had emptied the table never puts the old one back over the release",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::release_superseded, CodeCache::take",
        model_ref: "MC_VectorCacheReclamation_Green.cfg (GREEN) / MC_VectorCacheReclamation_Red_ReleaseReplaces.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/code_release_table.rs a_release_replaces_a_table_that_holds_nothing",
    },
    Property {
        family: "Vector cache reclamation",
        name: "INV_Budget / INV_PinnedCharge — reclamation stays within the node's budget: a table taken away keeps its charge while a search still reads it, its bytes go back once the readers are gone, and the reclaimed index takes room again only where it fits",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::take, CodeCache::insert_at; crates/database/db/src/index/vector/budget.rs Charge::grow, Charge::release; crates/database/db/src/index/vector/engine/diskann/reload.rs Reload::insert",
        model_ref: "MC_VectorCacheReclamation_Green.cfg (GREEN) / MC_VectorCacheReclamation_Red_KeepCharge.cfg / MC_VectorCacheReclamation_Red_RoomCheck.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/reclamation_lifecycle.rs a_pinned_table_keeps_its_charge_and_a_reload_takes_room_again, a_reclaimed_index_is_refused_the_room_another_took; crates/database/db/tests/vector/diskann_reclamation.rs cold_first_hot_later_uses_fewer_code_reads_with_reclamation",
    },
    Property {
        family: "Vector cache reclamation",
        name: "INV_SearchMissGeneration — a search and a merge read and keep codes only in a table of their own version (training and graph generation)",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::get_at, CodeCache::insert_at; crates/database/db/src/index/vector/engine/diskann/record.rs CodeReads, code_under; crates/database/db/src/index/vector/engine/diskann/back_edges.rs presence",
        model_ref: "MC_VectorCacheReclamation_Green.cfg (GREEN) / MC_VectorCacheReclamation_Red_SameGeneration.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/reclamation_lifecycle.rs a_search_reads_and_fills_only_its_own_generation, a_refused_code_is_reported_and_other_skips_are_not; crates/database/db/tests/vector/diskann_retrain.rs a_search_after_a_rebuild_takes_nothing_from_the_training_before",
    },
    Property {
        family: "Vector cache reclamation",
        name: "INV_NoCacheAfterDrop — a background merge that listed an index before it was dropped keeps no cache for it, so nothing no drop will evict again holds the node's budget",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/rebuild_task.rs rebuild_due_vector_indexes, holds_index; crates/database/db/src/index/vector/engine/diskann/reclamation.rs CodeCaches::get, CodeCaches::evict",
        model_ref: "MC_VectorSweepDrop_Green.cfg (GREEN) / MC_VectorSweepDrop_Red_NoLook.cfg / MC_VectorSweepDrop_Red_LookFirst.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/sweep_drop.rs a_sweep_keeps_no_cache_for_an_index_dropped_while_it_yields",
    },
    Property {
        family: "Vector cache reclamation",
        name: "run_accounted / run_within / read_table_is_counted / no_room_while_read / readers_drain / freed_table_frees_nothing / reload_reserves — through any order of steps the budget's counter is exactly what is in memory and within the limit; a reclaimed table stays counted while read, is given back once, and a reload afterwards takes room again",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::take; crates/database/db/src/index/vector/budget.rs Charge::grow, Charge::release; crates/database/db/src/index/vector/engine/diskann/reload.rs Reload::insert",
        model_ref: "VectorCacheReclamation.run_accounted / run_within / read_table_is_counted / no_room_while_read / readers_drain / freed_table_frees_nothing / reload_reserves",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/reclamation_lifecycle.rs a_pinned_table_keeps_its_charge_and_a_reload_takes_room_again, a_reclaimed_index_is_refused_the_room_another_took",
    },
];
