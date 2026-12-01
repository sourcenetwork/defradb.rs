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
    Property {
        // Whatever order an SDL lists its fields and indexes in and whatever
        // IDs each side assigned, the same definition is the same, and no
        // other difference is overlooked.
        family: "Add collection",
        name: "SameDefinition.reordered_is_same / same_means_same_items / changed_is_different / relation_compared_by_name",
        axis: Lean,
        anchor: "crates/foundation/schema/src/same_definition.rs same_definition, shape, named_kind",
        model_ref: "SameDefinition (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/collection/if_missing.rs the_same_sdl_again_is_kept, a_different_definition_fails_and_changes_nothing, a_patched_collection_is_the_same_as_its_current_sdl",
    },
    Property {
        // A collection added beside a kept one is hashed with the ID the kept
        // one has, so its ID is the hash of what is stored for it.
        family: "Add collection",
        name: "KeptRelationIdentity.identity_is_hash_of_stored / same_as_added_alone / remapped_after_is_wrong",
        axis: Lean,
        anchor: "crates/engine/query/src/sdl_parse/parser.rs SdlParser::with_kept_collections; crates/engine/query/src/sdl_parse/builder.rs SdlParser::build_collections",
        model_ref: "KeptRelationIdentity (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/collection/if_missing.rs a_relation_to_a_kept_collection_is_hashed_with_the_id_it_keeps, a_chain_behind_a_kept_collection_is_hashed_with_the_ids_it_is_stored_under, a_relation_to_a_collection_kept_in_a_transaction_is_hashed_with_its_id",
    },
];
