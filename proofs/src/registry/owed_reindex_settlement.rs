use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Owed reindex settlement",
        name: "OneRebuild / NewerRetained / NoHotRetry / NoLostWake / Settles",
        axis: Tla,
        anchor: "crates/database/db/src/definition/migration/reindex/owed.rs DB::settle_owed_reindex; crates/database/db/src/definition/migration/reindex/task.rs DB::take_reindex_turns, DB::settle_requested_reindex, DB::queue_reindex_after_commit; crates/database/db/src/index/deferred/requests.rs DrainRequests::request_reindex, DrainRequests::take_reindexes; crates/database/db/src/merge/merge_handler/stale_version.rs owe_reindex_off_active_version",
        model_ref: "MC_OwedReindexSettlement_{Green,Red_Overlap,Red_Newer,Red_HotRetry,Red_LostWake}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/definition/reindex_commit.rs schema_change_waits_for_a_busy_collection_then_settles_its_debt, a_unique_clash_backs_off_across_sweeps_without_delaying_other_collections; tools/integration-test/tests/testo/index/owed_reindex.rs off_version_merge_settles_indexes, maintenance_retries_a_failed_rebuild_without_another_schema_change, a_stopped_rebuild_stays_owed_and_the_next_schema_change_settles_it",
    },
    Property {
        family: "Owed reindex settlement",
        name: "newer_retained / current_cleared / failure_retryable / requests_coalesce / request_rearms",
        axis: Lean,
        anchor: "crates/database/db/src/definition/migration/reindex/owed.rs owed_under, clear_owed_reindex, record_failure; crates/database/db/src/index/deferred/requests.rs DrainRequests::request_reindex, DrainRequests::take_reindexes",
        model_ref: "OwedReindexSettlement (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/index/reindex_requests.rs a_storm_queues_one_request_per_collection_and_a_later_request_rearms; crates/database/db/tests/definition/reindex_commit.rs stale_completion_and_failure_keep_the_current_token",
    },
];
