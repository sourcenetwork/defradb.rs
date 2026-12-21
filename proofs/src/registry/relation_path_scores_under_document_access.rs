use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Relation path scores under document access",
        name: "gated_needs_every_document / gated_blocks_hidden_middle / score_ignores_hidden / ungated_passes_hidden_middle / gated_ignores_unreadable / ungated_reveals_unreadable / all_readable_unchanged — a BM25 score lifted along a relation path adds a route's leaf score only when every document on it, the leaf and each middle document, is one the reader may read: a route through an unreadable middle document adds nothing though its leaf is readable, the gated score, as a number, does not depend on a document the reader may not read even beside a readable route that matches, nothing changes for a reader who may read every document, and the same search without the gate does reveal whether an unreadable document matches",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/query/nested_fulltext.rs QueryRunner::compute_fulltext_path_scores; crates/engine/query/src/runner/mod.rs QueryRunner::read_gate; crates/engine/query/src/plan/read_gate.rs ReadGate::retain_readable; crates/engine/query/src/plan/permission_filter.rs AcpRead::bind",
        model_ref: "RelationScoreAccess.gated_needs_every_document / gated_blocks_hidden_middle / score_ignores_hidden / ungated_passes_hidden_middle / gated_ignores_unreadable / ungated_reveals_unreadable / all_readable_unchanged",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/bm25/relation_acp.rs a_relation_path_scores_only_from_documents_the_reader_can_read, a_transaction_scores_only_from_documents_the_reader_can_read, a_policy_on_the_root_collection_does_not_widen_the_leaf, a_path_to_the_document_a_root_points_at_scores_only_from_readable_ones, a_one_to_one_path_scores_only_from_documents_the_reader_can_read, a_path_through_a_document_the_reader_cannot_read_does_not_score, a_nested_selection_scores_its_path_only_from_documents_the_reader_can_read, a_remote_dac_owner_scores_her_owed_function_in_her_transaction, a_nac_admin_bypass_scores_and_a_read_only_identity_does_not, an_app_read_validator_hides_the_leaf_from_a_relation_path",
    },
];
