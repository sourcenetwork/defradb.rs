use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "storage, prolly, db (#3647)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View group merge (#3647 stage 2)",
        name: "run_exact_heads / run_with_exact / exact_heads_order_free / exact_split_order_free / run_lit_sandwich / lit_served_order_free / all_equiv_not_split / lit_order_matters / inexact_ancestry_stale",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/merge/head_set.rs fold; crates/building-blocks/crdt/src/field/lww.rs LwwField",
        model_ref: "ViewGroupMerge (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View group merge (#3647 stage 2)",
        name: "equiv_equivalence / equiv_same_inputs / equiv_same_output / nondeterministic_differs",
        axis: Lean,
        anchor: "crates/foundation/prolly/src/tree.rs Tree; crates/foundation/defra-core/src/block_encode.rs; crates/foundation/defra-core/src/view_block/leaf.rs ReadHeads::leaf_hash; crates/database/views/src/single/winner.rs equivalent_heads, competing",
        model_ref: "ViewGroupMergeEquivalence (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View group merge (#3647 stage 2)",
        name: "guarded_keeps_winner / guarded_served_same / guarded_nonempty / guarded_removed_reason / guarded_keeps_uncovered / guarded_idempotent / issue_example_covered / missing_merge_covered / missing_merge_winner_kept / late_drain_covered / late_drain_winner_kept / as_written_empties",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/merge/head_set.rs fold; crates/database/db/src/view/",
        model_ref: "ViewCoveredHeads (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View group merge (#3647 stage 2)",
        name: "diff_suffices / listed_sound / unchanged_listed / full_merge / none_listable / unchecked_lists_unseen / value_leaf_lists_unseen_writes / history_included / drain_adds_nothing",
        axis: Lean,
        anchor: "crates/foundation/prolly/src/diff.rs diff; crates/database/db/src/view/",
        model_ref: "ViewGroupMergePrecondition (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View group merge (#3647 stage 2)",
        name: "new_version_moves_forward / new_version_equivalent / ancestor_never_served / reuse_diverges / new_version_agrees",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/merge/head_set.rs fold; crates/database/db/src/view/",
        model_ref: "ViewGroupMergeNoReuse (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
