use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage (#3670)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // #3670: a read streams a row's pending document operands and folds
        // each run of them whose every part folds exactly as a binary counter,
        // landing the run on the document before an operand that does not.
        // The fold's associativity and the apply/fold law are the operator
        // contract `check_merge_operator` holds it to.
        family: "Document operand fold",
        name: "stream_applies_like_one_at_a_time / counterFold_eq_leftFold: streaming a row's operands through the binary-counter fold, landing the stack before each operand that does not fold exactly, gives the value applying them one at a time does",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/merge/mod.rs DefraMergeOperator::land, DefraMergeOperator::full_merge",
        model_ref: "OperandFold (lake build)",
        tiers: &[Contract],
        bound_by: "crates/engine/storage/src/backends/regolith/merge/tests/documents.rs a_binary_counter_operand_fold_applies_like_one_operand_at_a_time, a_long_operand_chain_folds_into_the_base_once_with_the_same_result, exact_runs_around_an_inexact_operand_land_in_commit_order",
    },
];
