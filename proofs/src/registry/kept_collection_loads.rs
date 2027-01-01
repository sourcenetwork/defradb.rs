use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Kept collection loads",
        name: "INV_OwnSnapshot / INV_KeptIsItsVersion: a read-only transaction handed a kept load works with the definition of its own snapshot, and a kept load is the definition its committed schema version stands for",
        axis: Tla,
        anchor: "crates/database/db/src/collection/loader.rs query_collection, LoadedCollections::publish; crates/database/db/src/txn/mod.rs DbTxn::committed_collections; crates/database/db/src/read/lensed/generation_cache.rs GenerationCache::get, GenerationCache::publish_all; crates/database/db/src/view/sync_eligibility.rs DB::catalogue; crates/engine/datastore/src/multistore.rs SharedTxn::advance_schema_version",
        model_ref: "MC_CommittedHandles_{Green,Red_AnyVersion,Red_WriterKeeps,Red_CountLater}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/src/collection/schema_version_tests.rs a_kept_load_never_answers_a_snapshot_of_another_version, a_writable_transaction_neither_uses_nor_keeps_a_load",
    },
];
