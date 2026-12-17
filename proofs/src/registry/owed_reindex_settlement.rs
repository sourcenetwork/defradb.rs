use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Owed reindex settlement",
        name: "IndexVisibility / SiblingMissing",
        axis: Tla,
        anchor: "crates/database/db/src/collection/loader.rs load_collection_for_fulltext; crates/database/db/src/read/fulltext.rs search; crates/database/db/src/collection/mod.rs Collection::fulltext_index_for_query",
        model_ref: "MC_FulltextRead_{Green,Red_Active,Red_AllFields,Red_Latest,Red_SkipSDL}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/collection/fulltext_index_status.rs a_fulltext_only_collection_uses_the_posting_snapshot, a_pinned_version_uses_its_own_dynamic_fulltext_declarations; tools/integration-test/tests/testo/index/owed_reindex.rs bm25_waits_for_the_rebuild_of_a_fulltext_only_collection",
    },
    Property {
        family: "Owed reindex settlement",
        name: "declared_visibility / dynamic_visibility / sibling_missing",
        axis: Lean,
        anchor: "crates/database/db/src/collection/index_status.rs IndexStatuses::load_for; crates/database/db/src/collection/mod.rs Collection::fulltext_index_for_query",
        model_ref: "FulltextRead (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/collection/fulltext_index_status.rs a_fulltext_only_collection_uses_the_posting_snapshot, a_pinned_version_uses_its_own_dynamic_fulltext_declarations; crates/database/db/src/collection/mod.rs a_dynamic_fulltext_backfill_is_not_queryable_even_without_reindex_debt, duplicate_fulltext_declarations_read_the_sdl_postings_that_writers_maintain",
    },
    Property {
        family: "Owed reindex settlement",
        name: "OneRebuild / NewerRetained / NoSpuriousDebt / NoHotRetry / NoLostWake / Settles",
        axis: Tla,
        anchor: "crates/database/db/src/definition/migration/reindex/owed.rs DB::settle_owed_reindex; crates/database/db/src/definition/migration/reindex/task.rs DB::take_reindex_turns, DB::settle_requested_reindex, DB::queue_reindex_after_commit; crates/database/db/src/owed/requests.rs Requests::request_reindex, Requests::take_reindexes; crates/database/db/src/merge/merge_handler/stale_version.rs owe_reindex_off_active_version",
        model_ref: "MC_OwedReindexSettlement_{Green,Red_Overlap,Red_Newer,Red_HotRetry,Red_LostWake,Red_SkipFullText,Red_SkipIndexes,Red_CountEncrypted}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/definition/reindex_commit.rs schema_change_waits_for_a_busy_collection_then_settles_its_debt, a_unique_clash_backs_off_across_sweeps_without_delaying_other_collections; tools/integration-test/tests/testo/index/owed_reindex.rs off_version_merge_settles_indexes, off_version_merge_rebuilds_a_fulltext_only_index, maintenance_retries_a_failed_rebuild_without_another_schema_change, a_stopped_rebuild_stays_owed_and_the_next_schema_change_settles_it; crates/database/db/tests/merge/off_version_reindex.rs an_encrypted_only_collection_owes_no_secondary_index_rebuild",
    },
    Property {
        family: "Owed reindex settlement",
        name: "stored_matches_cached / fulltext_only / no_managed_indexes / newer_retained / current_cleared / failure_retryable / requests_coalesce / request_rearms",
        axis: Lean,
        anchor: "crates/database/db/src/merge/merge_handler/stale_version.rs DbMergeHandler::owe_reindex_off_active_version; crates/database/db/src/definition/migration/reindex/owed.rs owed_under, clear_owed_reindex, record_failure; crates/database/db/src/owed/requests.rs Requests::request_reindex, Requests::take_reindexes",
        model_ref: "OwedReindexSettlement (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/merge/off_version_reindex.rs a_full_text_only_collection_owes_its_reindex_after_merge, a_stored_full_text_index_with_null_regular_indexes_owes_a_reindex, an_encrypted_only_collection_owes_no_secondary_index_rebuild; crates/database/db/tests/index/reindex_requests.rs a_storm_queues_one_request_per_collection_and_a_later_request_rearms; crates/database/db/tests/definition/reindex_commit.rs stale_completion_and_failure_keep_the_current_token",
    },
];
