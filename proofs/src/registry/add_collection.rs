use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Add collection",
        name: "INV_NoCollectionUnlessAllChecksPass / INV_AllOrNone",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/add/mod.rs DB::add_collection, prepare_new_collections, check_policies, check_collection_patch; crates/database/db/src/txn/registry/schemas.rs DbTransactionRegistry::add_collection; crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_in_txn; crates/database/db/src/collection/ops/create.rs DB::create_collections_atomic, DB::stage_new_collections",
        model_ref: "MC_AddCollection_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Add collection",
        name: "INV_WrittenOnce / INV_KeptIsSame / INV_CreatedIsOwn / INV_DiffersIsDifferent / INV_RefuseUnchanged",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/add/existing.rs Sorted::new, Sorted::answer; crates/foundation/schema/src/same_definition.rs same_definition; crates/database/db/src/collection/ops/add/mod.rs DB::add_collection_with; crates/database/db/src/collection/ops/create.rs DB::create_collections_atomic, DB::stage_new_collections; crates/database/db/src/collection/ops/version.rs DB::get_all_collection_versions_with_txn; crates/database/db/src/txn/registry/schemas.rs DbTransactionRegistry::add_collection",
        model_ref: "MC_AddCollectionIfMissing_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
