use super::{Axis::*, Property, Tier::*};

/// The crate this family's models cover.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Nested BM25 pages",
        name: "PageMatchesFullRanking — the child and its score match the requested position in the full ranking",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/query/nested_fulltext.rs apply_scoped_relation_fulltext_top_k, retain_relation_top_k_by_score; nested.rs apply_relation_limits",
        model_ref: "MC_NestedBm25Page_{Green,Red_FieldCut,Red_Offset}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/bm25/relation_paths.rs nested_pages_rank_the_sum_of_all_fields",
    },
    Property {
        family: "Nested BM25 pages",
        name: "combinedScore / singleSearch / lostWinner — only a single field may use the page bound during search",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/query/nested_fulltext.rs apply_scoped_relation_fulltext_top_k, compute_scoped_fulltext_scores",
        model_ref: "NestedBm25Page (lake build)",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/bm25/relation_paths.rs nested_pages_rank_the_sum_of_all_fields",
    },
];
