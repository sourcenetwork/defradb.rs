use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector), defra-core";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "RobustPrune blocked covered checks",
        name: "blocked_eq_sequential — checking candidates in blocks keeps exactly the edges the one-at-a-time walk keeps, for any cut into blocks",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/select/robust_prune.rs RobustPrune::keep; crates/foundation/defra-core/src/vector/kernel/mod.rs squared_euclidean_block",
        model_ref: "RobustPruneBlocks.blocked_eq_sequential / skipping_covered_eq_any / no_since_keeps_a_covered_edge",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/edge_selection.rs robust_prune_keeps_the_edges_one_at_a_time_checking_keeps",
    },
    Property {
        family: "RobustPrune blocked covered checks",
        name: "strict_keeps_every_copy_of_the_base — RobustPrune's cover test is strict, so a candidate that is an exact copy of the base is never covered and the copies of one vector keep their edges to each other; a copy of another candidate is still covered",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/select/robust_prune.rs RobustPrune::keep",
        model_ref: "RobustPruneBlocks.strict_never_covers_a_copy_of_the_base / strict_keeps_every_copy_of_the_base / strict_still_covers_a_copy_of_a_kept_edge / loose_drops_a_copy_of_the_base",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_duplicates.rs every_copy_of_a_repeated_vector_is_reachable, a_search_returns_every_copy_of_the_vector_it_names; crates/database/db/tests/vector/edge_selection.rs robust_prune_keeps_every_copy_of_the_base",
    },
];
