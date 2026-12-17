use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Indexed filter candidates",
        name: "For current-version candidates, matched and empty-upsert decisions validate compared fields; the candidate field hint adds no field conflicts",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/filter_index.rs QueryRunner::decide_no_match; crates/engine/query/src/runner/mutation_inputs.rs QueryRunner::resolve_filter_to_doc_ids",
        model_ref: "IndexedFilterCandidates.lean",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/index/update_filter_candidates.rs",
    },
    Property {
        family: "Indexed filter candidates",
        name: "INV_RejectedCandidateDecidesNothing / INV_MatchedUnchanged / INV_NoAddBesideNewMatch: the field hint for a current-version candidate is not validated, while retained-document and genuine no-match reads are validated; deletion and version checks are separate",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/filter_index.rs QueryRunner::index_filter_candidates, QueryRunner::decide_no_match; crates/database/db/src/read/lensed/fetcher/candidates.rs LensedDocFetcher::get_candidates_by_ids_impl; crates/engine/query/src/runner/mutation_inputs.rs QueryRunner::resolve_filter_to_doc_ids; crates/engine/query/src/plan/mutation/update.rs UpdateNode::next; crates/engine/query/src/plan/mutation/delete.rs DeleteNode::next; crates/engine/query/src/plan/mutation/upsert.rs UpsertNode::upsert_by_id",
        model_ref: "MC_IndexedFilterCandidates_{Green,Red_CandidatesValidated,Red_MatchedUnvalidated,Red_NoMatchUndecided}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/index/update_filter_candidates.rs two_indexed_filter_updates_of_different_documents_both_commit, indexed_filter_updates_of_different_documents_all_commit, an_indexed_filter_delete_commits_beside_a_write_of_a_rejected_candidate, an_indexed_filter_upsert_commits_beside_a_write_of_a_rejected_candidate, a_matched_document_that_stops_matching_fails_an_indexed_filter_update, a_matched_document_that_stops_matching_fails_an_indexed_filter_delete, a_matched_document_that_stops_matching_fails_an_indexed_filter_upsert, an_indexed_filter_upsert_that_adds_fails_when_a_candidate_starts_matching",
    },
    Property {
        family: "Indexed filter candidates",
        name: "INV_HiddenAddNotConflicted / INV_EmptyAddConflicted",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/mutation_inputs.rs QueryRunner::resolve_filter_to_doc_ids; crates/engine/query/src/runner/mutation.rs QueryRunner::authorize_mutation",
        model_ref: "MC_IndexedFilterHiddenMatch_{Green,Red}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/index/update_filter_candidates/acp.rs a_hidden_index_match_does_not_block_an_upsert_add",
    },
    Property {
        family: "Indexed filter candidates",
        name: "IndexedFilterCandidates.hidden_match_skips_no_match_read / genuine_no_match_requires_read",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/mutation_inputs.rs QueryRunner::resolve_filter_to_doc_ids; crates/engine/query/src/runner/mutation.rs QueryRunner::authorize_mutation",
        model_ref: "IndexedFilterCandidates.lean",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/index/update_filter_candidates/acp.rs a_hidden_index_match_does_not_block_an_upsert_add",
    },
];
