use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector), query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Graph-only similarity",
        name: "INV_GraphOnlyAddsNoPending — a similarity query with includePending false returns graph candidates and never discovers pending-only vectors, while the default still includes them",
        axis: Tla,
        anchor: "crates/engine/query/src/planner/vector_routing.rs route; crates/database/db/src/index/vector/engine/diskann/graph.rs search_graph, pending_candidates",
        model_ref: "MC_GraphOnlySimilarity_Green.cfg (GREEN) / MC_GraphOnlySimilarity_Red_AddsPending.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_streaming.rs graph_only_search_skips_a_pending_insert; tools/integration-test/tests/testo/query/simple/with_similarity_graph_only.rs graph_only_similarity_skips_pending_writes",
    },
    Property {
        family: "Graph-only similarity",
        name: "graph_only_returns_graph / graph_only_member_is_graph / default_includes_pending / graph_only_excludes_pending_only — the graph-only result is the graph list, and the default list keeps pending candidates",
        axis: Lean,
        anchor: "crates/engine/query/src/planner/vector_routing.rs route; crates/database/db/src/index/vector/engine/diskann/graph.rs search_graph",
        model_ref: "GraphOnlySimilarity.graph_only_returns_graph / graph_only_member_is_graph / default_includes_pending / graph_only_excludes_pending_only",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_streaming.rs graph_only_search_skips_a_pending_insert; tools/integration-test/tests/testo/query/simple/with_similarity_graph_only.rs graph_only_similarity_skips_pending_writes",
    },
];
