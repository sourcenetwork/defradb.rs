use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector), storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DiskANN pending cache",
        name: "INV_NoHiddenPending — a search using the in-memory pending list never misses a vector its snapshot or its own transaction has pending, through a rebuild that starts the generations over too",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/graph.rs pending_candidates; crates/database/db/src/index/vector/engine/diskann/pending_cache.rs PendingCache; crates/database/db/src/index/vector/engine/diskann/mod.rs insert, delete; crates/database/db/src/index/vector/engine/diskann/merge.rs merge_plan, merge",
        model_ref: "MC_PendingCache_Green.cfg / MC_PendingCache_Green_Rebuild.cfg (GREEN) / MC_PendingCache_Red_NoGeneration.cfg / MC_PendingCache_Red_NoTraining.cfg / MC_PendingCache_Red_OwnWrites.cfg / MC_PendingCache_Red_TruncateThroughHead.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_pending_cache.rs later_inserts_catch_the_copy_up_without_a_reload, a_transaction_finds_its_own_uncommitted_insert, a_merge_truncates_the_log_it_absorbed, an_insert_during_a_merge_stays_pending; crates/database/db/tests/vector/diskann_retrain.rs a_search_after_a_rebuild_takes_nothing_from_the_training_before, a_copy_of_the_training_before_published_late_is_replaced_not_used",
    },
    Property {
        family: "DiskANN pending cache",
        name: "prefix_covered — a cache loaded once and caught up on every logged insert holds every vector a snapshot of its generation has pending, and a merge that cuts the log anywhere loses no live vector",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/pending_cache.rs PendingCache; crates/database/db/src/index/vector/engine/diskann/mod.rs insert; crates/database/db/src/index/vector/engine/diskann/merge.rs merge_plan, merge",
        model_ref: "PendingCache.Covers.prefix_covered / catch_up_in_steps / merge_keeps_every_vector / truncate_through_head_loses",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_pending_cache.rs later_inserts_catch_the_copy_up_without_a_reload, a_catch_up_past_the_cap_is_refused, a_merge_truncates_the_log_it_absorbed",
    },
    Property {
        family: "DiskANN pending cache",
        name: "INV_ScoresLatest — a search scores each pending vector by the newest entry its snapshot or its own transaction holds, never an obsolete one or one from a cache ahead of it",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/graph.rs pending_candidates, snapshot_pending; crates/database/db/src/index/vector/engine/diskann/pending_cache.rs Copy::for_each_latest_through, Copy::caught_up, Segment::push, Segment::supersede",
        model_ref: "MC_PendingCache_Green.cfg (GREEN) / MC_PendingCache_Red_EveryVersion.cfg / MC_PendingCache_Red_FutureVersion.cfg / MC_PendingCache_Red_HeadBlindMarks.cfg / MC_PendingCache_Red_NoGapCheck.cfg / MC_PendingCache_Red_NoGeneration.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_pending_cache.rs an_updated_vector_is_scored_by_its_latest_code, a_transaction_scores_its_own_update_by_its_latest_code, a_snapshot_behind_the_copy_scores_the_codes_it_can_see, a_superseded_marker_respects_the_readers_head",
    },
    Property {
        family: "DiskANN pending cache",
        name: "scored_is_last — the code kept for a vector is that of its last entry visited, and a copy cut at a search's head scores as the search's own log does",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/graph.rs pending_candidates; crates/database/db/src/index/vector/engine/diskann/pending_cache.rs Copy::for_each_latest_through",
        model_ref: "PendingCache.Latest.scored_is_last / scored_append / cut_scores_snapshot / uncut_scores_future",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_pending_cache.rs an_updated_vector_is_scored_by_its_latest_code, a_snapshot_behind_the_copy_scores_the_codes_it_can_see",
    },
    Property {
        family: "DiskANN pending cache",
        name: "kept_is_newest — a search that skips an entry only when its superseded marker is at or before the search's head keeps exactly each vector's newest entry in reach",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/pending_cache.rs Segment::push, Segment::supersede, Copy::for_each_latest_through",
        model_ref: "PendingCache.Marks.kept_is_newest / newest_is_kept / one_kept_per_vector / next_decides / head_blind_marker_hides",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_pending_cache.rs a_superseded_marker_respects_the_readers_head, racing_catch_ups_agree_on_markers, a_folded_copy_keeps_one_entry_per_vector",
    },
    Property {
        family: "DiskANN pending cache",
        name: "INV_EvictedStaysEmpty — dropping the pending cache preserves candidate completeness and scoring, and completed updates leave the evicted cache empty",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/reclamation.rs CodeCaches::evict, evict_collection; crates/database/db/src/index/vector/engine/diskann/pending_cache.rs PendingCache::publish_if; crates/database/db/src/collection/ops/delete.rs delete_collection_as; crates/database/db/src/collection/ops/version.rs delete_collection_version_as",
        model_ref: "MC_PendingCache_Green_Evict.cfg (GREEN) / MC_PendingCache_Red_PublishAfterEviction.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/reclamation_lifecycle.rs a_pending_copy_published_while_its_index_is_dropped_gives_its_room_back, a_drop_during_an_update_clears_the_pending_copy_when_the_update_ends",
    },
    Property {
        family: "DiskANN pending cache",
        name: "INV_ClosedHasNoCopy — a cache closed by an index drop ends with no charged copy, whether the drop or an in-flight publisher or reload owns the update",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/pending_cache.rs PendingCache::close, PendingCache::publish_if, PendingUpdate::drop, PendingCache::clear_current",
        model_ref: "MC_PendingCacheClose_Green.cfg (GREEN) / MC_PendingCacheClose_Red_NoRecheck.cfg / MC_PendingCacheClose_Red_MarkAfterAsk.cfg / MC_PendingCacheClose_Red_ReadBeforeRelease.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/reclamation_lifecycle.rs a_pending_copy_published_while_its_index_is_dropped_gives_its_room_back, a_drop_during_an_update_clears_the_pending_copy_when_the_update_ends",
    },
];
