use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query, acp, defra-core";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Mutation targets",
        name: "INV_OnlyPermittedWritten / INV_RefusedWritesNothing / INV_ExactlyPermitted",
        axis: Tla,
        anchor: "crates/engine/query/src/mapper/mutation.rs DocIds; crates/engine/query/src/runner/mutation.rs QueryRunner::authorize_mutation, AuthorizedMutation::write_targets; crates/engine/query/src/runner/mutation_inputs.rs QueryRunner::all_doc_ids; crates/engine/acp/src/dac.rs require_canonical_object",
        model_ref: "MC_MutationTargets_{Green,Green_ForgottenConversion,Green_UnresolvedTargets,Red_NoCanonical,Red_NoCanonicalNoRefusal,Red_NoResolve,Red_NoResolveNoFailClosed}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/acp/dac/doc_id_spelling.rs; tools/integration-test/tests/testo/acp/dac/untargeted_mutation.rs",
    },
    Property {
        family: "Mutation targets",
        name: "MutationTargets.decision_is_the_documents / strict_never_allows_a_refused_document / only_permitted_written / untargeted_is_match_all / no_checked_set_writes_nothing",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/doc_id.rs ParsedDocId::canonical_text; crates/engine/acp/src/dac.rs require_canonical_object; crates/engine/query/src/runner/mutation.rs QueryRunner::authorize_mutation",
        model_ref: "MutationTargets.lean",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/acp/dac/untargeted_mutation.rs",
    },
];
