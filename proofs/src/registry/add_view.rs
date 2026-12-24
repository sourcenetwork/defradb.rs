use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, schema, defra-node, cli (#2321)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Add view",
    name: "INV_NoViewUnlessAllChecksPass / INV_AllOrNone / INV_BuiltOnlyCreated / INV_SameAnswer",
    axis: Tla,
    anchor: "crates/database/db/src/view/client/mod.rs DbTransactionRegistry::add_view, view_source; crates/foundation/schema/src/definition_validation/stored_views.rs protected_source_of_stored_view; crates/database/db/src/collection/ops/create.rs DB::create_view_collections_as; crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_in_txn; crates/entry-points/defra-node/src/db_impls.rs DbSchemaOps::add_view; crates/database/db/src/client/db_client.rs DbClient::add_view",
    model_ref: "MC_AddView_{Green,Red_*}.cfg / MC_AddView_Green_NoAcp.cfg",
    tiers: &[Boundary],
    bound_by: "",
}];
