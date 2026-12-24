use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DiskANN rerank behind a pending backlog",
        name: "INV_DeepBehindBacklog / INV_MergedPaysNone / INV_RankedEachIdOnce / INV_RankedLiveAdmitted / INV_RankedCount — one code-sorted pool re-ranks 2 * LSearch slots of live admitted results while the pending scan added a candidate and LSearch once merged, the copies of one code sharing a slot and every copy of a slot taken being re-ranked, deduplicating a document that is both in the graph and pending",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/graph.rs search_graph, pending_candidates, walk, fit, same_slot, by_distance",
        model_ref: "MC_DiskAnnRerank_Green.cfg (GREEN) / MC_DiskAnnRerank_Red_ShallowBehindBacklog.cfg / MC_DiskAnnRerank_Red_DeepWhenMerged.cfg / MC_DiskAnnRerank_Red_DuplicateResults.cfg / MC_DiskAnnRerank_Red_CountScanned.cfg / MC_DiskAnnRerank_Red_CopiesTakeSlots.cfg / MC_DiskAnnRerank_Red_NoFallback.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_recall_gate.rs a_pending_backlog_reranks_deeper_for_recall, the_default_l_search_holds_its_recall_behind_a_backlog, an_updated_document_is_returned_once, a_selective_filter_behind_a_backlog_finds_its_nearest; crates/database/db/tests/vector/diskann_duplicates.rs copies_of_a_neighbour_do_not_crowd_out_distinct_neighbours, a_walk_through_a_huge_group_of_copies_is_bounded",
    },
    Property {
        family: "DiskANN rerank behind a pending backlog",
        name: "rerank_within_depth / rerank_keeps_only_live_admitted / rerank_ids_nodup / depth_behind_backlog / merged_pays_none / a_copy_of_the_last_slot_is_kept / fit_slots_within / fit_is_prefix — the re-rank loop keeps the live admitted distinct results of at most depth slots, a copy of the slot just taken being kept past the depth, a pending scan doubles the depth while a merged index does not, and the walk's candidate list keeps at most `l` slots cut only between slots",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/graph.rs search_graph, pending_candidates, walk, fit, same_slot, by_distance",
        model_ref: "DiskAnnRerank.depth_behind_backlog / merged_pays_none / rerank_within_depth / rerank_keeps_only_live_admitted / rerank_ids_nodup / a_copy_of_the_last_slot_is_kept / copies_share_one_slot / pending_entries_take_a_slot_each / fit_slots_within / fit_is_prefix / a_group_takes_one_place / shallow_depth_misses_a_pending_neighbour",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_recall_gate.rs a_pending_backlog_reranks_deeper_for_recall, the_default_l_search_holds_its_recall_behind_a_backlog, an_updated_document_is_returned_once, a_selective_filter_behind_a_backlog_finds_its_nearest; crates/database/db/tests/vector/diskann_duplicates.rs copies_of_a_neighbour_do_not_crowd_out_distinct_neighbours, a_walk_through_a_huge_group_of_copies_is_bounded",
    },
];
