use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Truncate validator",
        name: "INV_RefusalPreservesRows / INV_OnceBeforeRemoval / INV_CallbackOnce / INV_CallerPreparation / INV_ExactSelectionApproval / INV_NoExplainCallback",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/mutation.rs QueryRunner::execute_parsed_mutations, QueryRunner::authorize_truncate; crates/engine/query/src/runner/prepare.rs QueryRunner::prepare_mutations; crates/engine/query/src/access_hooks/write.rs WriteValidationInput::prepared_request",
        model_ref: "MC_TruncateValidator_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Truncate validator",
        name: "refusal_preserves / acceptance_preserves_filter / exact_approval_selection / no_explain_preparation",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/mutation.rs QueryRunner::execute_parsed_mutations, QueryRunner::authorize_truncate; crates/engine/query/src/runner/prepare.rs QueryRunner::prepare_mutations",
        model_ref: "TruncateValidator.lean",
        tiers: &[Boundary],
        bound_by: "",
    },
];
