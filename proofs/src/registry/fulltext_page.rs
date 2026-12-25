use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Full-text page order",
    name: "same_page / two_batches / floor_first",
    axis: Lean,
    anchor: "crates/engine/query/src/planner/fulltext_page.rs best_first, RankedSearch::of; crates/engine/query/src/plan/scan/ranked.rs RankedScan::next_read",
    model_ref: "FulltextPage (lake build)",
    tiers: &[Boundary],
    bound_by: "tools/integration-test/tests/testo/query/bm25/page.rs a_page_is_a_slice_of_the_whole_ranking, a_score_floor_reads_no_document_below_it",
}];
