use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Owed reindex settlement",
        name: "OneRebuild / NewerRetained / NoHotRetry / Settles",
        axis: Tla,
        anchor: "crates/database/db/src/definition/migration/reindex/owed.rs DB::settle_owed_reindex; crates/database/db/src/definition/migration/reindex/task.rs DB::settle_requested_reindexes, DB::queue_reindex_after_commit; crates/database/db/src/index/deferred/requests.rs DrainRequests::request_reindex, DrainRequests::take_reindexes; crates/database/db/src/merge/merge_handler/stale_version.rs owe_reindex_off_active_version",
        model_ref: "MC_OwedReindexSettlement_{Green,Red_Overlap,Red_Newer,Red_HotRetry}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/definition/reindex_settlement.rs requests_rearm_the_owner_without_starting_a_second_rebuild, failure_or_cancellation_releases_only_its_collection; tools/integration-test/tests/testo/index/owed_reindex.rs off_version_merge_settles_indexes, maintenance_retries_a_failed_rebuild_without_another_schema_change",
    },
    Property {
        family: "Owed reindex settlement",
        name: "newer_retained / current_cleared / failure_retryable / requests_coalesce / request_rearms",
        axis: Lean,
        anchor: "crates/database/db/src/definition/migration/reindex/owed.rs owed_under, clear_owed_reindex; crates/database/db/src/index/deferred/requests.rs DrainRequests::request_reindex, DrainRequests::take_reindexes",
        model_ref: "OwedReindexSettlement (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
