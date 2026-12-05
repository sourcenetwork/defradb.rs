use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query, db, datastore, storage";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Transaction view stamp",
    name: "INV_ServedCurrent: a statement served the schema kept under an unchanged view stamp is checked against the view its transaction sees, since every catalog change, write to a view key, savepoint rollback and schema commit moves the stamp and a build is kept under the stamp read before listing",
    axis: Tla,
    anchor: "crates/engine/query/src/runner/mod.rs request_schema, keep_view; crates/engine/query/src/runner/introspection/cache.rs view_stamped, view_put; crates/database/db/src/collection/provider.rs view_stamp; crates/database/db/src/txn/catalog.rs stamp, changed; crates/engine/datastore/src/multistore.rs catalog_writes, note_write; crates/engine/storage/src/keys/systemstore.rs CATALOG_PREFIXES, is_catalog_key",
    model_ref: "MC_TxnViewStamp_{Green,Red_UncountedWrite,Red_UncountedRollback,Red_StampAfterListing}.cfg",
    tiers: &[Boundary],
    bound_by: "",
}];
