use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db (vector)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Small HNSW indexes",
        name: "FindsClosest — the nearest live vector can be found without a graph path",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/hnsw/search.rs search_with_ef_where",
        model_ref: "HnswSmallIndexGreen.cfg / HnswSmallIndexWalkRed.cfg / HnswSmallIndexCountRed.cfg / HnswSmallIndexBreadthRed.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/chunk/rank_best_chunk.rs default_hnsw_finds_the_only_matching_chunk_among_duplicates",
    },
    Property {
        family: "Small HNSW indexes",
        name: "best_le_each — the minimum belongs to an eligible row and no eligible row beats it",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/flat.rs search_prepared",
        model_ref: "HnswSmallIndex.best_le_each / HnswSmallIndex.best_is_eligible",
        tiers: &[Boundary],
        bound_by: "",
    },
];
