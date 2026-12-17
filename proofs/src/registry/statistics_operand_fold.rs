use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage (#4335)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // #4335: the store folds two adjacent full-text statistics operands
        // into one before a read, in any grouping, when each pair of their
        // numbers leans the same way. Adding the fold to a value gives what
        // adding the operands in turn gives, and refuses where they refuse;
        // operands of opposite sign never fold, since their sum can hide an
        // overflow the unfolded merge refuses on.
        family: "Statistics operand fold",
        name: "apply_fold / fold_tree_applies_like_one_at_a_time: adding the fold of any grouping of valid statistics operands to a valid value gives the value, or the refusal, that adding them one at a time gives; opposite_directions_refused / cancelling_notes_would_hide_an_overflow: operands that lean opposite ways do not fold",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/merge/mod.rs DefraMergeOperator::partial_merge, DefraMergeOperator::full_merge",
        model_ref: "StatsOperandFold (lake build)",
        tiers: &[Contract],
        bound_by: "crates/engine/storage/src/backends/regolith/merge/tests/values.rs a_statistics_fold_refuses_where_the_unfolded_merge_does, whole_value_operands_touch_every_part_through_folds, malformed_operands_and_stats_overflow_are_rejected",
    },
];
