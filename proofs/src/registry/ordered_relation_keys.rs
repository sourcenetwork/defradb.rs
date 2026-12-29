use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Ordered relation keys",
        name: "INV_Progress / INV_List / INV_Reverse / INV_Virtual / INV_Missing / INV_Backing / INV_Kind / INV_Owner / INV_Stored / INV_Identity / INV_Explicit / INV_Auth / INV_Vector / INV_Text / INV_Retry / INV_Scope / INV_Format / INV_Inactive / INV_Quarantine / INV_Compare / INV_Reuse / INV_Create / INV_Txn / INV_Restore / INV_Ensure / INV_Manager / INV_Activate / INV_Open / INV_Marker / INV_Clear / INV_Reset / INV_Early / INV_Unique / INV_Null / INV_Distinct / INV_WriteUnique / INV_WriteNull / INV_WriteDistinct / INV_Legacy / INV_Keep / INV_Name / INV_Schema / INV_Staged",
        axis: Tla,
        anchor: "crates/database/db/src/index/create.rs IndexCreation::requested, DB::reconcile_ordinary_index; crates/database/db/src/index/in_txn.rs DB::create_index_in; crates/database/db/src/collection/ops/mod.rs DB::load_collections; crates/database/db/src/index/relation_repair.rs DB::repair_relation_indexes, DB::repair_activated_indexes, RepairPage::run; crates/database/db/src/index/backfill.rs DB::backfill_index; crates/database/db/src/index/manager/mod.rs IndexManager::index_batch_from",
        model_ref: "MC_OrderedRelationKeys_{Green,Red_*}.cfg",
        tiers: &[Behavioral],
        bound_by: "proofs/tests/behavioral/unique_isolation.rs an_ordered_relation_checks_existing_and_new_owners; tools/integration-test/tests/testo/index/ordered_relation_keys.rs a_unique_author_rejects_a_second_post_but_allows_missing_authors, an_explicit_foreign_key_and_the_object_are_one_definition, duplicate_authors_fail_both_unique_builds, a_transaction_resolves_each_composite_column_before_comparison, reverse_and_missing_keys_leave_no_index; crates/database/db/tests/index/ordered_relation_keys.rs opening_rebuilds_only_legacy_relation_keys_and_keeps_failures, reconciliation_matches_the_stored_foreign_key, activating_a_legacy_version_does_not_elect_a_unique_winner, loading_a_legacy_definition_checks_format_before_staging_a_build, a_primary_without_storage_is_never_ready, keeping_a_declared_index_compares_its_stored_terms",
    },
    Property {
        family: "Ordered relation keys",
        name: "prefix_congruence / alias_equivalent / no_virtual_keys / refusal / populated / absent",
        axis: Lean,
        anchor: "crates/database/db/src/index/ordered.rs resolve_column, resolve_ordered_fields; crates/database/db/src/index/manager/value_extraction.rs IndexManager::index_input; crates/database/db/src/index/duplicate.rs refuse_duplicate_index",
        model_ref: "OrderedRelationKeys (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
