use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Ordered relation keys",
        name: "INV_Create / INV_Name / INV_Compare / INV_WriteUnique / INV_WriteNull",
        axis: Tla,
        anchor: "crates/database/db/src/index/create.rs IndexCreation::requested; crates/database/db/src/index/duplicate.rs refuse_duplicate_index; crates/database/db/src/index/manager/mod.rs IndexManager::on_document_create",
        model_ref: "MC_OrderedRelationKeys_{Green,Red_Create,Red_Name,Red_Compare,Red_WriteUnique,Red_WriteNull}.cfg",
        tiers: &[Behavioral],
        bound_by: "proofs/tests/behavioral/unique_isolation.rs an_ordered_relation_checks_existing_and_new_owners",
    },
    Property {
        family: "Ordered relation keys",
        name: "INV_Auth / INV_Vector / INV_Text",
        axis: Tla,
        anchor: "crates/database/db/src/index/create.rs DefineIndexAttempt::run, DB::stage_index_definition; crates/database/db/src/index/duplicate.rs refuse_duplicate_index",
        model_ref: "MC_OrderedRelationKeys_{Green,Red_Auth,Red_Vector,Red_Text}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Ordered relation keys",
        name: "INV_Taken / INV_Move / INV_Manager / INV_List / INV_Reverse / INV_Virtual / INV_Missing / INV_Explicit / INV_Retry / INV_Format / INV_Quarantine / INV_Reuse / INV_Txn / INV_Ensure / INV_Activate / INV_Open / INV_Unique / INV_WriteDistinct / INV_Legacy / INV_Keep / INV_Staged",
        axis: Tla,
        anchor: "crates/database/db/src/index/create.rs DB::reconcile_ordinary_index; crates/database/db/src/index/duplicate.rs refuse_duplicate_index; crates/database/db/src/index/in_txn.rs DB::create_index_in; crates/database/db/src/collection/ops/mod.rs DB::load_collections; crates/database/db/src/index/relation_repair.rs DB::repair_relation_indexes, DB::repair_activated_indexes; crates/database/db/src/index/manager/value_extraction.rs IndexManager::index_update",
        model_ref: "MC_OrderedRelationKeys_{Green,Red_Taken,Red_Move,Red_Manager,Red_List,Red_Reverse,Red_Virtual,Red_Missing,Red_Explicit,Red_Retry,Red_Format,Red_Quarantine,Red_Reuse,Red_Txn,Red_Ensure,Red_Activate,Red_Open,Red_Unique,Red_WriteDistinct,Red_Legacy,Red_Keep,Red_Staged}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/index/ordered_relation_keys.rs a_taken_name_precedes_a_missing_column, a_unique_author_rejects_a_second_post_but_allows_missing_authors, an_explicit_foreign_key_and_the_object_are_one_definition, duplicate_authors_fail_both_unique_builds, a_transaction_resolves_each_composite_column_before_comparison, reverse_and_missing_keys_leave_no_index; crates/database/db/tests/index/ordered_relation_keys.rs a_null_projection_does_not_hide_a_change_of_author, opening_rebuilds_only_legacy_relation_keys_and_keeps_failures, reconciliation_matches_the_stored_foreign_key, activating_a_legacy_version_does_not_elect_a_unique_winner, loading_a_legacy_definition_checks_format_before_staging_a_build, a_primary_without_storage_is_never_ready, keeping_a_declared_index_compares_its_stored_terms",
    },
    Property {
        family: "Ordered relation keys",
        name: "INV_Progress / INV_Backing / INV_Kind / INV_Owner / INV_Stored / INV_Identity / INV_Scope / INV_Inactive / INV_Restore / INV_Marker / INV_Clear / INV_Reset / INV_Early / INV_Null / INV_Distinct / INV_Schema",
        axis: Tla,
        anchor: "crates/database/db/src/index/ordered.rs resolve_ordered_fields; crates/database/db/src/index/relation_repair.rs RepairPage::run; crates/database/db/src/index/backfill.rs DB::backfill_index; crates/database/db/src/index/manager/mod.rs IndexManager::index_batch_from",
        model_ref: "MC_OrderedRelationKeys_{Green,Red_Backing,Red_Kind,Red_Owner,Red_Stored,Red_Identity,Red_Scope,Red_Inactive,Red_Restore,Red_Marker,Red_Clear,Red_Reset,Red_Early,Red_Null,Red_Distinct,Red_Schema}.cfg",
        tiers: &[Boundary],
        bound_by: "",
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
