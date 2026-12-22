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
        name: "selected_keeps_every_copy — copies of the base are decided by copy-group slots, never by cover: they take up to half of max slots, the copies nearest the base in id order, half on each side (a base above or below every copy takes the last or first ones), so a copy joining the group by an update is held by its neighbours, and another vector's copy group puts forward one rotating representative that the cover test judges like a lone neighbour",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/select/robust_prune.rs RobustPrune::keep, RobustPrune::copy_slots; crates/database/db/src/index/vector/engine/diskann/graph.rs DiskAnn::link, DiskAnn::prune; crates/database/db/src/index/vector/engine/diskann/merge.rs DiskAnn::merge_slice",
        model_ref: "RobustPruneBlocks.strict_never_covers_a_copy_of_the_base / selected_keeps_every_copy / window_caps_a_copy_group / window_holds_the_member_just_below / window_holds_the_member_just_above / top_window_takes_the_newest / bottom_window_takes_the_oldest / one_representative_per_group / a_covered_representative_is_dropped / strict_keeps_a_distinct_tie / loose_drops_a_copy_of_the_base",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_duplicates.rs every_copy_of_a_repeated_vector_is_reachable, copies_that_arrive_by_update_join_the_group, a_search_returns_every_copy_of_the_vector_it_names, copies_inserted_after_training_stay_reachable_after_a_merge, a_lossy_update_and_merge_keeps_every_copy_reachable, more_copies_than_r_leave_the_entry_navigable, a_copy_group_past_the_slack_limit_stays_reachable, a_fresh_copy_group_of_r_or_more_stays_reachable_after_a_merge, copies_of_a_neighbour_do_not_crowd_out_distinct_neighbours; crates/database/db/tests/vector/edge_selection.rs robust_prune_keeps_every_copy_of_the_base, more_copies_than_r_leave_slots_and_rotate_across_bases, a_base_above_its_copies_takes_the_newest_ones, a_covered_copy_group_of_another_vector_is_dropped; tools/integration-test/tests/testo/index/vector_diskann_duplicates.rs every_copy_is_reachable_after_a_lossy_update_and_merge",
    },
];
