use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Add collection",
        name: "INV_NoCollectionUnlessAllChecksPass / INV_AllOrNone",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/add/mod.rs DB::add_collection_checked, prepare_new_collections, check_policies, check_collection_patch; crates/database/db/src/access/dac/mod.rs DB::validate_policy_attachment, DB::validate_resource_interface; crates/database/db/src/txn/registry/schemas.rs DbTransactionRegistry::add_collection; crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections; crates/database/db/src/collection/ops/create.rs DB::create_collections_atomic, DB::stage_new_collections",
        model_ref: "MC_AddCollection_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Add collection",
        name: "INV_WrittenOnce / INV_KeptIsSame / INV_CreatedIsOwn / INV_DiffersIsDifferent / INV_RefuseUnchanged / INV_KeepSameNeverConflicts / INV_HashedWithStored / INV_ToldBeforeCommit / INV_PreparesBounded / INV_RefusedForOwed / INV_LiftsOnlyCreated / INV_NoUnauthoredAttach / INV_KeptAnswered",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/add/existing.rs Sorted::new, Sorted::answer; crates/foundation/schema/src/same_definition.rs same_definition; crates/foundation/schema/src/kept.rs KeptCollections::of, KeptCollections::named, KeptCollections::id; crates/database/db/src/collection/ops/add/mod.rs DB::check_policies; crates/database/db/src/collection/ops/add/if_missing.rs DB::add_collections_prepared, attempt_beside, prepare_beside, targets; crates/database/db/src/txn/attempt.rs DB::transact_db_or_end; crates/database/db/src/txn/mod.rs DbTxn::join_collection_acp_registrations; crates/database/db/src/collection/ops/create.rs DB::create_collections_atomic, DB::stage_beside, DB::check_policy_attachments_in_txn; crates/database/db/src/access/dac/mod.rs DB::validate_policy_attachment_in_txn; crates/database/db/src/collection/ops/version.rs DB::get_all_collection_versions_with_txn; crates/database/db/src/txn/registry/schemas.rs DbTransactionRegistry::add_collection",
        model_ref: "MC_AddCollectionIfMissing_{Green,Green_Changing,Green_Author,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Whatever order an SDL lists its fields and indexes in and whatever
        // IDs each side assigned, the same definition is the same, and no
        // other difference is overlooked. A collection whose SDL leaves out the
        // other side of a relation is compared with that side as it is stored.
        family: "Add collection",
        name: "SameDefinition.reordered_is_same / same_means_same_items / changed_is_different / relation_compared_by_name / alone_is_stored / stated_otherwise_differs / blind_is_wrong",
        axis: Lean,
        anchor: "crates/foundation/schema/src/same_definition.rs same_definition, shape, target_name; crates/foundation/schema/src/kept.rs KeptCollections::of, counterpart; crates/engine/query/src/sdl_parse/builder.rs SdlParser::collect_primary_directives, SdlParser::stored_counterpart",
        model_ref: "SameDefinition (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/collection/if_missing.rs the_same_sdl_again_is_kept, a_different_definition_fails_and_changes_nothing, a_patched_collection_is_the_same_as_its_current_sdl; crates/database/db/tests/collection/if_missing/relation.rs a_collection_is_the_same_without_the_other_side_of_its_relation, a_collection_that_says_something_else_differs_without_its_counterpart",
    },
    Property {
        // A collection added beside a kept one is hashed with the ID the kept
        // one has, so its ID is the hash of what is stored for it, and no kept
        // collection is a head it is hashed with.
        family: "Add collection",
        name: "KeptRelationIdentity.identity_is_hash_of_stored / same_as_added_alone / remapped_after_is_wrong / added_beside_kept_is_alone / kept_head_is_wrong",
        axis: Lean,
        anchor: "crates/engine/query/src/sdl_parse/parser.rs SdlParser::with_kept_collections; crates/engine/query/src/sdl_parse/builder.rs SdlParser::build_collections",
        model_ref: "KeptRelationIdentity (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/collection/if_missing.rs a_relation_to_a_kept_collection_is_hashed_with_the_id_it_keeps, a_chain_behind_a_kept_collection_is_hashed_with_the_ids_it_is_stored_under, a_relation_to_a_collection_kept_in_a_transaction_is_hashed_with_its_id; crates/database/db/tests/collection/if_missing/relation.rs a_kept_name_that_starts_with_a_new_one_does_not_change_its_identity, a_kept_target_does_not_change_the_order_new_collections_are_hashed_in",
    },
];
