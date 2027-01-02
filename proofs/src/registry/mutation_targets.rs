use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query, acp, defra-core, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Mutation targets",
        name: "INV_OnlyPermittedWritten / INV_OnlyReadableDisclosed / INV_RefusedWritesNothing / INV_ExactlyPermitted",
        axis: Tla,
        anchor: "crates/engine/query/src/mapper/mutation.rs DocIds; crates/engine/query/src/runner/mutation.rs QueryRunner::authorize_mutation, AuthorizedMutation::write_targets; crates/engine/query/src/runner/mutation_inputs.rs QueryRunner::all_doc_ids; crates/engine/query/src/runner/version.rs QueryRunner::render_historical_relation; crates/engine/query/src/derived_relationships.rs derived_relationships; crates/engine/acp/src/dac.rs require_canonical_object; crates/database/db/src/docid/map.rs alias_target, canonical_doc_ids; crates/engine/query/src/runner/mutation.rs QueryRunner::naming_canonical_doc_ids; crates/engine/query/src/runner/mod.rs QueryRunner::decided_doc_id; crates/database/db/src/write/create/gate.rs",
        model_ref: "MC_MutationTargets_{Green,Green_ForgottenConversion,Green_ForgottenLink,Green_UnresolvedTargets,Red_NoAliasBind,Red_NoAliasRead,Red_NoAliasWrite,Red_NoCanonical,Red_NoCanonicalLink,Red_NoCanonicalNoRefusal,Red_NoReadRefusal,Red_NoResolve,Red_NoResolveNoFailClosed}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/acp/dac/doc_id_spelling.rs; tools/integration-test/tests/testo/acp/dac/untargeted_mutation.rs; crates/entry-points/defra-node/tests/integration/doc_id_alias.rs; crates/entry-points/defra-node/tests/integration/v015_doc_id_alias.rs",
    },
    Property {
        family: "Mutation targets",
        name: "MutationTargets.decision_is_the_documents / strict_never_allows_a_refused_document / followed_only_if_readable / canonical_text_once / fast_path_is_the_display_form / only_permitted_written / untargeted_chooses_what_match_all_chooses / policy_writes_only_the_checked_set / an_old_doc_id_is_decided_as_its_document / an_old_doc_id_skips_the_check",
        axis: Lean,
        anchor: "crates/database/db/src/docid/map.rs alias_target; crates/foundation/defra-core/src/doc_id.rs ParsedDocId::canonical_text, is_canonical; crates/engine/acp/src/dac.rs require_canonical_object; crates/engine/query/src/runner/mutation.rs QueryRunner::authorize_mutation, AuthorizedMutation::write_targets",
        model_ref: "MutationTargets.lean",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/acp/dac/untargeted_mutation.rs; crates/entry-points/defra-node/tests/integration/v015_doc_id_alias.rs",
    },
];
