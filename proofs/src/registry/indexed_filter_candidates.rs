use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Indexed filter candidates",
        name: "Matched and empty-upsert decisions validate compared fields; rejected candidates add no field conflicts",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/filter_index.rs QueryRunner::decide_no_match; crates/engine/query/src/runner/mutation_inputs.rs QueryRunner::resolve_filter_to_doc_ids",
        model_ref: "IndexedFilterCandidates.lean",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/index/update_filter_candidates.rs",
    },
    Property {
        family: "Indexed filter candidates",
        name: "INV_RejectedCandidateDecidesNothing / INV_MatchedUnchanged / INV_NoAddBesideNewMatch: an indexed filter mutation's candidate read is never validated, while its read of each matched document and an adding upsert's read of every candidate are",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/filter_index.rs QueryRunner::index_filter_candidates, QueryRunner::decide_no_match; crates/database/db/src/read/lensed/fetcher/candidates.rs LensedDocFetcher::get_candidates_by_ids_impl; crates/engine/query/src/runner/mutation_inputs.rs QueryRunner::resolve_filter_to_doc_ids; crates/engine/query/src/plan/mutation/update.rs UpdateNode::next",
        model_ref: "MC_IndexedFilterCandidates_{Green,Red_CandidatesValidated,Red_MatchedUnvalidated,Red_NoMatchUndecided}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/index/update_filter_candidates.rs two_indexed_filter_updates_of_different_documents_both_commit, indexed_filter_updates_of_different_documents_all_commit, an_indexed_filter_delete_commits_beside_a_write_of_a_rejected_candidate, an_indexed_filter_upsert_commits_beside_a_write_of_a_rejected_candidate, a_matched_document_that_stops_matching_fails_an_indexed_filter_update, an_indexed_filter_upsert_that_adds_fails_when_a_candidate_starts_matching",
    },
];
