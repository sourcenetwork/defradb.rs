use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vector epoch identity",
        name: "CacheIdentity / PlanIdentity / Reachable / DroppedClean / ResumeScheduled / SurvivorLive: epoch identity and durable recovery survive two switches, abort and restart",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/index.rs merge, cleanup_page; crates/database/db/src/index/vector/engine/diskann/cache.rs get_at; crates/database/db/src/index/vector/epoch_cleanup.rs resume_vector_epoch_cleanups, remove_page",
        model_ref: "VectorEpochIdentity.tla / MC_VectorEpochIdentity_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/vector_epoch.rs cache_reads_and_merge_plans_do_not_cross_epochs, reopen_resumes_retired_epoch_cleanup, drop_reclaims_retired_and_live_epochs",
    },
    Property {
        family: "Vector epoch identity",
        name: "injective / fits / stale_plan / page_budget: epoch identities do not collide, stale plans preserve the log, and cleanup shares one page budget",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/cache.rs version; crates/database/db/src/index/vector/engine/diskann/merge.rs merge; crates/database/db/src/index/vector/epoch_cleanup.rs clear_page",
        model_ref: "VectorEpochIdentity (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/vector_epoch.rs cache_reads_and_merge_plans_do_not_cross_epochs, reindex_clear_retains_epoch_and_counts_bounded_pages",
    },
];
