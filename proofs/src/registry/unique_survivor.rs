use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage, db, integration-test";
const PLAN: &str = "crates/database/db/src/index/manager/unique.rs IndexManager::save_resolving_unique_conflict, IndexManager::save_healing_stale_unique; crates/engine/storage/src/index/unique.rs UniqueIndex::save_holders, UniqueIndex::delete, UniqueIndex::update, UniqueIndex::holders; crates/database/db/src/definition/migration/format.rs DB::rebuild_indexes_owed";
const CASE: &str = "tools/integration-test/tests/testo/index/unique_survivor.rs a_unique_lookup_promotes_the_surviving_document; crates/database/db/tests/index/manager.rs three_claimants_promote_in_public_id_order; crates/database/db/tests/index/unique_upgrade.rs an_upgrade_recovers_the_surviving_unique_holder; crates/engine/storage/tests/integration/index_tests.rs unique_reads_and_updates_preserve_competing_claims, unique_update_preserves_singleton_across_equivalent_encodings, unique_empty_slot_blocks_save_until_deleted";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Unique lookups promote the smallest surviving public document ID",
        name: "Unique lookups promote the smallest surviving public document ID",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "UniqueSurvivor.survives / promote / retain / released / sameLocation",
        tiers: &[Tier::Boundary],
        bound_by: CASE,
    },
    Property {
        family: "Unique lookups promote the smallest surviving public document ID",
        name: "INV_Holders",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_UniqueSurvivor_{Green,Red_Old,Red_Id,Red_Json,Red_All,Red_Forget,Red_Local,Red_Replay,Red_Clear,Red_Loser,Red_Vacant,Red_Duplicate,Red_Alias,Red_Decode,Red_Stuck}.cfg",
        tiers: &[Tier::Boundary],
        bound_by: CASE,
    },
];
