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
        name: "selected_keeps_every_copy — copies are decided by copy-group slots, never by cover: copies of the base take up to half of max slots, rotating with the base id across the copy group, so a copy group larger than R neither fills the edge list nor strands any copy",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/select/robust_prune.rs RobustPrune::keep, RobustPrune::copy_slots; crates/database/db/src/index/vector/engine/diskann/graph.rs DiskAnn::link, DiskAnn::prune",
        model_ref: "RobustPruneBlocks.strict_never_covers_a_copy_of_the_base / selected_keeps_every_copy / window_caps_a_copy_group / window_rotates_over_every_member / window_covers_every_position / strict_keeps_a_distinct_tie / loose_drops_a_copy_of_the_base",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_duplicates.rs every_copy_of_a_repeated_vector_is_reachable, a_search_returns_every_copy_of_the_vector_it_names, copies_inserted_after_training_stay_reachable_after_a_merge, a_lossy_update_and_merge_keeps_every_copy_reachable, more_copies_than_r_leave_the_entry_navigable; crates/database/db/tests/vector/edge_selection.rs robust_prune_keeps_every_copy_of_the_base, more_copies_than_r_leave_slots_and_rotate_across_bases; tools/integration-test/tests/testo/index/vector_diskann_duplicates.rs every_copy_is_reachable_after_a_lossy_update_and_merge",
    },
];
