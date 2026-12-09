use super::{Axis::*, Property, Tier::*};

/// The crate this family's models cover.
pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HNSW search breadth",
        name: "INV_BridgeSurvives / INV_SmallSearchFindsMatch / INV_ScanFitsBudget / INV_DistantCopyAvailable: copies leave room for a bridge and small searches score disconnected records within budget",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/select/heuristic.rs Heuristic::select; crates/database/db/src/index/vector/engine/hnsw/search.rs Hnsw::search_with_ef_where",
        model_ref: "MC_HnswBreadth_Green.cfg / MC_HnswBreadth_Red_Copies.cfg / MC_HnswBreadth_Red_GraphOnly.cfg / MC_HnswBreadth_Red_NoBudget.cfg / MC_HnswBreadth_Red_DistantCopies.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_similarity_hnsw_repeated_vectors.rs hnsw_finds_a_distinct_match_beyond_the_search_breadth; tools/integration-test/tests/testo/chunk/rank_best_chunk.rs default_hnsw_finds_the_match_among_repeated_chunks; crates/database/db/tests/vector/hnsw_breadth.rs bounded_search_scores_disconnected_records_in_a_legacy_graph, repeated_vectors_keep_the_graph_route_to_a_distinct_match; crates/database/db/tests/vector/edge_selection.rs repeated_vectors_leave_a_slot_for_a_distinct_bridge, repeated_vectors_fill_spare_slots_with_a_different_base",
    },
    Property {
        family: "HNSW search breadth",
        name: "representatives_first / copy_fills_spare_slot / links_bounded / small_search_reads_all / large_search_uses_graph: distinct vectors use slots before copies, and a search within budget sees every record",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/select/heuristic.rs Heuristic::select; crates/database/db/src/index/vector/engine/flat.rs scan_nearest",
        model_ref: "HnswBreadth (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/edge_selection.rs repeated_vectors_leave_a_slot_for_a_distinct_bridge, repeated_vectors_fill_spare_slots_with_a_different_base; crates/database/db/tests/vector/hnsw_breadth.rs bounded_search_scores_disconnected_records_in_a_legacy_graph",
    },
];
