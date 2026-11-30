use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db (DiskANN)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vector cache reclamation",
        name: "INV_SafeEviction / INV_PinnedCharge / INV_Budget",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/reclamation.rs Registry::reclaim, Search::finish, CodeCaches::evict; crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::reclaim, CodeCache::detach",
        model_ref: "MC_VectorCacheReclamation_Green.cfg (GREEN) / MC_VectorCacheReclamation_Red_ColdOnly.cfg / MC_VectorCacheReclamation_Red_SameTable.cfg / MC_VectorCacheReclamation_Red_LiveOnly.cfg / MC_VectorCacheReclamation_Red_KeepCharge.cfg / MC_VectorCacheReclamation_Red_SkipLoading.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/reclamation_lifecycle.rs a_pinned_table_keeps_its_charge, refresh_and_drop_do_not_publish_stale_tables; tools/integration-test/tests/testo/node/vector_cache_reclamation.rs a_hot_index_reclaims_room_from_an_older_cold_index",
    },
    Property {
        family: "Vector cache reclamation",
        name: "INV_MissGeneration",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::get_at, CodeCache::insert_at",
        model_ref: "MC_VectorCacheReclamation_Green.cfg (GREEN) / MC_VectorCacheReclamation_Red_SameGeneration.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/reclamation_lifecycle.rs a_miss_from_an_older_snapshot_does_not_fill_a_reclaimed_table",
    },
    Property {
        family: "Vector cache reclamation",
        name: "retire_conserves / release_conserves / admit_within_limit",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/cache.rs CodeCache::reclaim; crates/database/db/src/index/vector/budget.rs Charge::grow, Charge::release",
        model_ref: "VectorCacheReclamation.retire_conserves / release_conserves / admit_within_limit",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/reclamation_lifecycle.rs a_pinned_table_keeps_its_charge",
    },
];
