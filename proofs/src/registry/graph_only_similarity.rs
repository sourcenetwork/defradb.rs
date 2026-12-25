use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector), query";

const TLA_ANCHOR: &str = "crates/engine/query/src/planner/vector_routing.rs route, refuse_unrouted_graph_only, graph_only_similarities, similarities; crates/foundation/schema/src/index.rs keeps_pending_writes (VectorAlgorithm, VectorIndexDescription); crates/database/db/src/index/vector/index.rs search_counted; crates/database/db/src/index/vector/engine/diskann/mod.rs search_prepared_with_pending; crates/database/db/src/index/vector/engine/diskann/graph.rs search_graph; crates/engine/query/src/plan/scan.rs open_vector_stream, open_vector_fallback_scan; crates/engine/query/src/plan/chunk_similarity/routed.rs ChunkSimilarityScanNode::init";

const BOUND_BY: &str = "tools/integration-test/tests/testo/query/simple/with_similarity_graph_only.rs graph_only_similarity_skips_pending_writes, a_graph_only_page_the_graph_cannot_fill_stays_short, a_graph_only_page_wider_than_the_budget_searches_the_graph, a_graph_only_query_on_an_untrained_index_misses_no_document, a_graph_only_query_on_an_untrained_deferred_index_stays_short, a_graph_only_query_the_index_does_not_answer_is_refused, a_graph_only_doc_id_query_on_a_vector_index_is_refused, a_graph_only_doc_id_query_asking_for_a_version_is_refused, a_graph_only_empty_cid_query_on_a_vector_index_is_refused, a_graph_only_cid_query_on_a_vector_index_is_refused, a_graph_only_query_on_an_index_without_pending_writes_is_unchanged, a_graph_only_refusal_follows_the_index_of_the_querys_metric, a_graph_only_child_under_an_app_read_validator_is_refused; tools/integration-test/tests/testo/explain/debug/with_similarity.rs static_explain_of_a_graph_only_query_is_not_refused; tools/integration-test/tests/testo/chunk/rank_graph_only.rs a_graph_only_chunk_page_keeps_the_parents_it_found, an_untrained_graph_only_chunk_page_reads_the_collection, a_graph_only_doc_id_query_on_a_chunk_index_is_refused, a_nested_graph_only_query_on_a_chunk_index_is_refused, a_graph_only_grouped_chunk_query_is_refused, a_graph_only_grouped_query_on_a_chunk_embedding_is_refused, a_graph_only_grouped_chunk_subscription_is_refused_before_opening; crates/engine/query/src/planner/chunk_similarity_tests.rs a_graph_only_similarity_inside_a_group_is_refused, a_child_similarity_without_read_rules_routes_through_the_childs_index, a_child_under_an_app_read_validator_is_refused; crates/engine/query/src/planner/chunk_passage_tests/page.rs a_graph_only_index_that_runs_out_keeps_the_passages_it_found; crates/engine/query/src/runner/similarity_validation_tests.rs graph_only_subscription_on_a_diskann_index_is_refused_before_opening, a_graph_only_selection_under_a_group_is_refused_before_opening, a_policy_gated_chunk_ranking_is_refused_by_every_static_explain, an_app_read_validated_chunk_ranking_is_refused_by_every_static_explain, a_child_under_an_app_read_validator_is_refused_by_every_static_explain; crates/database/db/tests/index/deferred_vector.rs a_graph_only_search_leaves_out_the_backlog, a_graph_only_search_of_an_empty_graph_returns_nothing; crates/database/db/tests/vector/diskann_streaming.rs graph_only_search_skips_a_pending_insert";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Graph-only similarity",
        name: "INV_GraphOnlyAddsNoPending — a graph-only similarity query never returns a document only the pending set holds: it skips the pending set and backlog, takes neither the staging nor the collection fallback once it left pending writes out, and is refused where the index does not answer it",
        axis: Tla,
        anchor: TLA_ANCHOR,
        model_ref: "MC_GraphOnlySimilarity_Green.cfg (GREEN) / MC_GraphOnlySimilarity_Red_AddsPending.cfg, MC_GraphOnlySimilarity_Red_StagingFallback.cfg, MC_GraphOnlySimilarity_Red_CollectionFallback.cfg, MC_GraphOnlySimilarity_Red_UnroutedRuns.cfg (RED)",
        tiers: &[Contract],
        bound_by: BOUND_BY,
    },
    Property {
        family: "Graph-only similarity",
        name: "INV_UntrainedFindsAll / INV_UntrainedRanksStaging — a graph-only query on an untrained DISKANN index reads the staging set; a synchronous index left nothing out and is topped up from the collection, while a deferred index keeps its backlog and stays short",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/mod.rs search_prepared_with_pending; crates/database/db/src/index/vector/index.rs search_counted; crates/engine/query/src/plan/scan.rs open_vector_fallback_scan; crates/engine/query/src/plan/chunk_similarity/routed.rs ChunkSimilarityScanNode::init",
        model_ref: "MC_GraphOnlySimilarity_Green.cfg (GREEN) / MC_GraphOnlySimilarity_Red_UntrainedEmpty.cfg, MC_GraphOnlySimilarity_Red_UntrainedDeferredFallback.cfg (RED)",
        tiers: &[Contract],
        bound_by: BOUND_BY,
    },
    Property {
        family: "Graph-only similarity",
        name: "INV_NoPendingSetUnchanged — on an index that keeps no pending writes the option changes nothing, the collection fallback included",
        axis: Tla,
        anchor: "crates/engine/query/src/planner/vector_routing.rs route; crates/foundation/schema/src/index.rs keeps_pending_writes; crates/engine/query/src/planner/chunk_similarity.rs chunk_route_scan",
        model_ref: "MC_GraphOnlySimilarity_Green.cfg (GREEN) / MC_GraphOnlySimilarity_Red_NoNormalize.cfg (RED)",
        tiers: &[Contract],
        bound_by: BOUND_BY,
    },
    Property {
        family: "Graph-only similarity",
        name: "graph_only_no_pending / untrained_no_pending_finds_all / no_pending_set_unchanged / default_includes_pending — a graph-only answer holds no document only the pending set holds, a synchronous untrained index's page misses no document, a deferred untrained index keeps its backlog out, an index without pending writes answers both queries alike, and the default keeps the pending writes",
        axis: Lean,
        anchor: TLA_ANCHOR,
        model_ref: "GraphOnlySimilarity.graph_only_no_pending / untrained_no_pending_finds_all / no_pending_set_unchanged / default_includes_pending",
        tiers: &[Contract],
        bound_by: BOUND_BY,
    },
];
