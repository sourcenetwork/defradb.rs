use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A transaction's collection cache (#2780) keeps a shared folded map
        // and a short recent layer, so a load copies at most that layer. The
        // cache is internal to a transaction; crates/database/db/tests/collection/cache.rs
        // checks the same laws on the Rust type. Boundary.
        family: "Transaction collection cache",
        name: "add_view / remove_view / fold_view / populate_view / add_recent_bounded / add_recent_names_nodup / remove_recent_names_nodup / names_nodup / len_eq_names_length: the two layers answer every lookup as one map would, their names stay unique, their length is the view domain's size, and the layer a load copies stays bounded",
        axis: Lean,
        anchor: "crates/database/db/src/collection/cache.rs CollectionCache::get, CollectionCache::add_entry, CollectionCache::fold, CollectionCache::remove, CollectionCache::populate_entries",
        model_ref: "CollectionCacheLayers (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Transaction collection cache",
        name: "INV_RenameLookup: staging and publishing a renamed definition use the registered key",
        axis: Tla,
        anchor: "crates/database/db/src/definition/patch/store.rs store_new_version; crates/database/db/src/txn/mod.rs DbTxn::cache_collection_named; crates/database/db/src/collection/views.rs SchemaView::get, SchemaView::names",
        model_ref: "MC_TxnSchemaHeads_Green.cfg / MC_TxnSchemaHeads_Red_RegisteredLookup.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/collection_version/updates/transaction_branch_ids.rs rename_patch_keeps_the_registered_lookup_name, a_read_only_transaction_answers_a_renamed_collection_by_its_registered_name",
    },
    Property {
        family: "Transaction collection cache",
        name: "rename_lookup: replacing the registered entry yields the renamed definition and preserves other lookup answers",
        axis: Lean,
        anchor: "crates/database/db/src/collection/cache.rs CollectionCache::add_named, CollectionCache::populate_named; crates/database/db/src/txn/mod.rs DbTxn::get_collection, DbTxn::load_all_collections",
        model_ref: "TxnSchemaHeads.lean",
        tiers: &[Boundary],
        bound_by: "",
    },
];
