use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "client, db, lens, query, http, cli, ffi, defra-node, defra-wasm, schema";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A field name, kind and CRDT change takes the versioned lens path;
        // unsupported field properties stay refused, and no changed field is
        // visible in place or without the migration edge.
        family: "Schema-evolution operations in the core",
        name: "INV_NoInPlace / INV_NoUnmigratedChange / INV_KindConverted / INV_RenameMoved / INV_IndexFollowsRename / INV_RefusalStable",
        axis: Tla,
        anchor: "crates/foundation/schema/src/definition_validation/field_mutation.rs existing_field_mutations, ExistingFieldMutation::changes_kind, ExistingFieldMutation::renames; crates/foundation/schema/src/definition_validation/update_validators.rs validate_field_not_mutated, validate_indexes_not_modified; crates/foundation/schema/src/field_rename.rs field_renames, carry_field_renames; crates/database/db/src/definition/patch/store.rs DB::store_new_version; crates/database/db/src/definition/migration/set.rs DB::stage_migration",
        model_ref: "MC_SchemaFieldMigration_{Green,Red_NoLens,Red_NoVersion,Red_EmptyLensKind,Red_EmptyLensRename,Red_AddedRoute,Red_NoIndexCarry}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/collection_version/updates/replace/field/mutation.rs collection_version_update_rename_field_with_lens, collection_version_update_crdt_with_an_empty_lens, collection_version_update_kind_with_an_empty_lens_is_refused, collection_version_update_kind_with_a_preregistered_empty_lens_is_refused, collection_version_update_rename_with_an_empty_lens_is_refused, collection_version_update_rename_with_an_empty_lens_registered_later_is_refused, collection_version_update_making_a_field_non_nillable_is_refused, collection_version_update_renaming_an_indexed_field_carries_the_index, collection_version_update_existing_field_change_requires_lens; tools/integration-test/tests/testo/net/sync/collection_version/field_mutation.rs a_synced_renamed_field_replaces_the_old_field_definition; crates/foundation/schema/src/field_rename.rs field_renames, carry_field_renames; crates/foundation/schema/src/collection.rs missing_index_fields",
    },
    Property {
        // The functional classifier keeps the supported set to name, kind and
        // CRDT changes, and refuses the other existing-field properties.
        family: "Schema-evolution operations in the core",
        name: "SchemaFieldMutation.requires_lens_is_narrow / classified / other_property_refused / docid_refused / drops_nillability_refused / unchanged_not_required_or_refused / unchanged_name_kept / shadowed_name_kept / renamed_carried",
        axis: Lean,
        anchor: "crates/foundation/schema/src/definition_validation/field_mutation.rs ExistingFieldMutation::requires_lens, ExistingFieldMutation::refusal; crates/foundation/schema/src/field_rename.rs field_renames",
        model_ref: "SchemaFieldMutation (lake build)",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/collection_version/updates/replace/field/mutation.rs collection_version_update_rename_field_with_lens, collection_version_update_crdt_with_an_empty_lens, collection_version_update_kind_with_an_empty_lens_is_refused, collection_version_update_making_a_field_non_nillable_is_refused, collection_version_update_existing_field_change_requires_lens; tools/integration-test/tests/testo/net/sync/collection_version/field_mutation.rs a_synced_renamed_field_replaces_the_old_field_definition",
    },
    Property {
        family: "Schema-evolution operations in the core",
        name: "INV_Keep / INV_Match / INV_Real: synced definitions preserve only the matching placeholder's transform and leave held definitions unchanged",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/definition.rs DbMergeHandler::process_collection_definition_delta_merge",
        model_ref: "MC_SyncedMigrationTransform_{Green,Red_Drop,Red_Head}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/merge/collection_predecessor.rs",
    },
    Property {
        family: "Schema-evolution operations in the core",
        name: "SyncedMigrationTransform.matching_preserved / mismatched_not_carried / no_edge_no_transform / real_unchanged / absent_no_transform",
        axis: Lean,
        anchor: "crates/database/db/src/merge/merge_handler/definition.rs DbMergeHandler::process_collection_definition_delta_merge",
        model_ref: "SyncedMigrationTransform (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/merge/collection_predecessor.rs",
    },
    Property {
        // Add collection, collection patch, set-active, set-migration,
        // add/list lens and get collections each have one core function
        // every edge calls: it checks NAC before any effect, runs in the
        // transaction the context carries (a patch included) or else
        // autocommits, and rolls back a failed patch or set-active
        // statement. A definition change in a transaction reads the grants
        // in it, and the HTTP edge checks none; adding and
        // listing lenses and listing collections check the committed grants.
        family: "Schema-evolution operations in the core",
        name: "INV_NoEffectWithoutPermission / INV_TxnNeverAutocommits / INV_TxnDecidesAtItsSnapshot / INV_FailedStatementRollsBack / INV_StuckNeverCommits",
        axis: Tla,
        anchor: "crates/database/db/src/txn/registry/lifecycle.rs add_collection_as, get_collections_as, patch_collection_as, set_active_collection_version_as, set_migration_as, add_lens_as, list_lenses_as; crates/database/db/src/txn/registry/schemas.rs add_collection, set_migration_in_txn_as; crates/database/db/src/txn/registry/collections.rs set_collection_active_in_txn_as, delete_collections_in_txn_as; crates/database/db/src/txn/registry/patches.rs patch_collection_in_txn_as; crates/database/db/src/txn/registry/owned.rs OwnedTxn::after_request, OwnedTxn::commit; crates/surfaces/http/src/auth_middleware.rs auth_middleware; crates/entry-points/defra-node/src/node_core/collection.rs; crates/surfaces/http/src/handlers/{collections,lens}.rs; crates/surfaces/wasm/src/client/collection_ops.rs",
        model_ref: "MC_CoreDispatch_{Green,Red_NoNac,Red_IgnoreTxn,Red_EdgeOutsideTxn,Red_CommittedRead,Red_KeepFailed,Red_KeepFailedSetActive,Red_CommitStuck}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/txn/definition_nac_scope.rs txn_add_collection_after_permission_revocation_conflicts, txn_set_active_collection_version_after_permission_revocation_conflicts, txn_set_migration_after_permission_revocation_conflicts, txn_delete_collection_after_permission_revocation_conflicts; tools/integration-test/tests/testo/txn/patch_collection_scope.rs txn_patch_collection_after_permission_revocation_conflicts; tools/integration-test/tests/testo/txn/patch_collection.rs txn_patch_collection_with_commit_succeeds, txn_patch_collection_without_commit_patch_not_applied, txn_failed_patch_rolls_back_only_its_own_changes",
    },
    Property {
        // Listing lenses returns every module of every lens, in order, as
        // Go's `model.Lens`; it used to keep only the first.
        family: "Schema-evolution operations in the core",
        name: "LensListing.listed_keeps_modules / listed_length",
        axis: Lean,
        anchor: "crates/foundation/lens/src/wasm.rs WasmTransformStore::list; crates/foundation/lens/src/store.rs list; crates/database/db/src/txn/registry/lifecycle.rs list_lenses_as",
        model_ref: "LensListing (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // #2378: a lens's ID is the CID of blocks that record every module and
        // every argument value, as Go's lens store writes them; it used to
        // hash the first module and only string arguments.
        family: "Schema-evolution operations in the core",
        name: "LensId.configBlock_injective / new_numbers_differ / new_keeps_later_modules / empty_lens_has_block",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/lens_block.rs build_lens_ipld_blocks, build_module_blocks; crates/database/db/src/definition/migration/committed_lenses.rs PreparedLens::new, module_arguments; crates/foundation/defra-core/src/lens_argument.rs encode_lens_argument",
        model_ref: "LensId (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/defra-core/tests/integration/lens_block_id.rs every_module_and_argument_value_counts, an_empty_lens_has_gos_config_block_cid",
    },
    Property {
        // A peer merges a version only after registering its transform, an
        // answer is the transform of the document it was read from (a
        // create's, an update's or an upsert's response included), no computed
        // value is stored, a misfit output is a query error, a request that
        // does not reference a function field runs no transform and is not
        // failed by it, a gated collection's answer discloses no value, and a
        // document the caller may not read is never transformed, while a
        // top-level aggregate computes the field of every document it admits.
        family: "Schema-evolution operations in the core",
        name: "INV_TransformBeforeVersion / INV_AnswerOfStored / INV_ReadNoWrite / INV_KindFits / INV_UnreferencedRunsNone / INV_UnreferencedNotFailed / INV_NoGatedDisclosure / INV_NoHiddenTransform / INV_FailedWriteRollsBack / INV_FilterReadsStaged",
        axis: Tla,
        anchor: "crates/database/db/src/read/lensed/functions.rs apply_function_fields, apply_function_fields_authorized; crates/engine/query/src/plan/function_field.rs AuthorizedFunctionFields, declared_function_fields, extend_mapping; crates/engine/query/src/plan/permission_filter.rs PermissionFilterNode::next, wrap_computing; crates/engine/query/src/runner/plan.rs split_function_field_filter, split_function_field_filter_parts, partition_conditions, build_plan; crates/engine/query/src/function_fields.rs FunctionFields::of_select, FunctionFields::of_source; crates/engine/query/src/runner/query/select.rs execute_select_internal, function_fields_of; crates/engine/query/src/runner/query/aggregate.rs execute_top_level_aggregate; crates/engine/query/src/runner/explain/execute.rs execute_explain_with_vars; crates/engine/query/src/runner/prepare_fetcher.rs PreparationFetcher; crates/engine/query/src/plan/mutation/update.rs refresh_function_fields; crates/engine/query/src/plan/mutation/response_fields.rs fill_response_function_fields, computed_document; crates/database/db/src/collection/value.rs put_document_value; crates/database/db/src/merge/merge_handler/definition.rs field_definition_to_description; crates/surfaces/p2p-adapter/src/transport_version_syncer.rs sync",
        model_ref: "MC_QueryFunctionFields_{Green,Red_NoTransform,Red_StaleResponse,Red_PersistVirtual,Red_NoKindCheck,Red_ComputeUnreferenced,Red_DiscloseHidden,Red_DiscloseGuest,Red_ComputeHidden,Red_CommitFailed,Red_FilterCommitted,Red_AggregateMissing}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/issues/t_3516.rs a_hidden_document_is_never_transformed, a_policy_aggregate_computes_the_documents_the_caller_may_read, a_function_transform_synced_with_its_collection_version_answers_on_the_peer, updates_and_cid_reads_answer_function_fields_of_their_document, a_transform_output_that_misfits_the_kind_is_a_query_error, a_failing_transform_fails_only_requests_that_reference_its_field, a_later_mutation_filters_on_a_staged_function_field, a_view_computes_the_function_fields_its_query_references; crates/database/db/tests/merge/field_definition_overlay.rs a_partial_field_block_clears_a_removed_function_link; crates/database/db/tests/read/lensed_functions.rs a_read_that_references_no_function_field_runs_no_transform; crates/engine/query/src/function_fields_tests.rs a_view_filter_literal_is_not_a_function_field_reference",
    },
    Property {
        // Computing a function field updates only that virtual map entry and
        // leaves the stored document fields, including their writeability,
        // unchanged; a field the request does not reference is not set.
        family: "Schema-evolution operations in the core",
        name: "QueryFunctionFields.setComputed_preserves_other / setComputed_reads_value / setComputed_idempotent / computed_not_writable / other_writable / unreferenced_unchanged / referenced_reads_value / writeResponse_reads_transform / gatedError_discloses_nothing / partition_preserves / flatten_preserves / disjunction_not_split / alias_reads_renamed_field / hidden_neither_runs_nor_answers / unreferenced_neither_runs_nor_answers / admitted_runs_and_answers",
        axis: Lean,
        anchor: "crates/database/db/src/read/lensed/functions.rs apply_function_fields; crates/building-blocks/document/src/document.rs Document::set_virtual, Document::set",
        model_ref: "QueryFunctionFields (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/issues/t_3516.rs function_fields_are_available_to_selection_filter_and_order, function_fields_require_registered_transforms_and_are_read_only",
    },
    Property {
        // A peer merges a version only after registering its transform, an
        // answer is the transform of the document it was read from (a
        // create's, an update's or an upsert's response included), no computed
        // value is stored, a misfit output is a query error, a request that
        // does not reference a function field runs no transform and is not
        // failed by it, a gated collection's answer discloses no value, and a
        // document the caller may not read is never transformed, while a
        // top-level aggregate computes the field of every document it admits.
        family: "Schema-evolution operations in the core",
        name: "INV_TransformBeforeVersion / INV_AnswerOfStored / INV_ReadNoWrite / INV_KindFits / INV_UnreferencedRunsNone / INV_UnreferencedNotFailed / INV_NoGatedDisclosure / INV_NoHiddenTransform / INV_FailedWriteRollsBack / INV_FilterReadsStaged",
        axis: Tla,
        anchor: "crates/database/db/src/read/lensed/functions.rs apply_function_fields, apply_function_fields_authorized; crates/engine/query/src/plan/function_field.rs AuthorizedFunctionFields, declared_function_fields, extend_mapping; crates/engine/query/src/plan/permission_filter.rs PermissionFilterNode::next, wrap_computing; crates/engine/query/src/runner/plan.rs split_function_field_filter, split_function_field_filter_parts, partition_conditions, build_plan; crates/engine/query/src/function_fields.rs FunctionFields::of_select, FunctionFields::of_source; crates/engine/query/src/runner/query/select.rs execute_select_internal, function_fields_of; crates/engine/query/src/runner/query/aggregate.rs execute_top_level_aggregate; crates/engine/query/src/runner/explain/execute.rs execute_explain_with_vars; crates/engine/query/src/runner/prepare_fetcher.rs PreparationFetcher; crates/engine/query/src/plan/mutation/update.rs refresh_function_fields; crates/engine/query/src/plan/mutation/response_fields.rs fill_response_function_fields, computed_document; crates/database/db/src/collection/value.rs put_document_value; crates/database/db/src/merge/merge_handler/definition.rs field_definition_to_description; crates/surfaces/p2p-adapter/src/transport_version_syncer.rs sync",
        model_ref: "MC_QueryFunctionFields_{Green,Red_NoTransform,Red_StaleResponse,Red_PersistVirtual,Red_NoKindCheck,Red_ComputeUnreferenced,Red_DiscloseHidden,Red_DiscloseGuest,Red_ComputeHidden,Red_CommitFailed,Red_FilterCommitted,Red_AggregateMissing}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/issues/t_3516.rs a_hidden_document_is_never_transformed, a_policy_aggregate_computes_the_documents_the_caller_may_read, a_function_transform_synced_with_its_collection_version_answers_on_the_peer, updates_and_cid_reads_answer_function_fields_of_their_document, a_transform_output_that_misfits_the_kind_is_a_query_error, a_failing_transform_fails_only_requests_that_reference_its_field, a_later_mutation_filters_on_a_staged_function_field, a_view_computes_the_function_fields_its_query_references; crates/database/db/tests/merge/field_definition_overlay.rs a_partial_field_block_clears_a_removed_function_link; crates/database/db/tests/read/lensed_functions.rs a_read_that_references_no_function_field_runs_no_transform; crates/engine/query/src/function_fields_tests.rs a_view_filter_literal_is_not_a_function_field_reference",
    },
    Property {
        // Computing a function field updates only that virtual map entry and
        // leaves the stored document fields, including their writeability,
        // unchanged; a field the request does not reference is not set.
        family: "Schema-evolution operations in the core",
        name: "QueryFunctionFields.setComputed_preserves_other / setComputed_reads_value / setComputed_idempotent / computed_not_writable / other_writable / unreferenced_unchanged / referenced_reads_value / writeResponse_reads_transform / gatedError_discloses_nothing / partition_preserves / flatten_preserves / disjunction_not_split / alias_reads_renamed_field / hidden_neither_runs_nor_answers / unreferenced_neither_runs_nor_answers / admitted_runs_and_answers",
        axis: Lean,
        anchor: "crates/database/db/src/read/lensed/functions.rs apply_function_fields; crates/building-blocks/document/src/document.rs Document::set_virtual, Document::set",
        model_ref: "QueryFunctionFields (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/issues/t_3516.rs function_fields_are_available_to_selection_filter_and_order, function_fields_require_registered_transforms_and_are_read_only",
    },
    Property {
        // #2517: a document saved at another version is stored with that
        // version's layout only when it is a real definition of the same
        // collection; a placeholder (often in the orphan collection) is
        // treated as unknown, so the value stays under the owning collection.
        family: "Schema-evolution operations in the core",
        name: "DocStoreTarget.stored_under_owner / placeholder_never_lays_out / old_stores_under_orphan",
        axis: Lean,
        anchor: "crates/database/db/src/collection/crud.rs Collection::save_with_datastore_priorities",
        model_ref: "DocStoreTarget (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // HTTP build mode does not change the requested index kind.
        family: "Schema-evolution operations in the core",
        name: "INV_KindPreserved / INV_SyncWaits",
        axis: Tla,
        anchor: "crates/surfaces/http/src/handlers/index/go_api.rs go_create_index; crates/surfaces/http/src/index_adapter.rs IndexAdapter::create_index; crates/database/db/src/index/client.rs DB::create_index_as; crates/database/db/src/index/create.rs create_index, start_index",
        model_ref: "MC_HttpIndexBuild_{Green,Green_Sync,Red_Vector,Red_Early}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/index/async_backfill_migration.rs async_backfill_restart_after_non_zero_watermark_resumes_to_ready",
    },
    Property {
        // The vector config and background selection are independent.
        family: "Schema-evolution operations in the core",
        name: "IndexBuildMode.kind_independent / background_ordered / background_vector",
        axis: Lean,
        anchor: "crates/surfaces/http/src/handlers/index/go_api.rs go_create_index; crates/surfaces/http/src/index_adapter.rs IndexAdapter::create_index; crates/database/db/src/index/client.rs DB::create_index_as",
        model_ref: "IndexBuildMode (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/http/src/handlers/index/go_api.rs background_build_and_vector_configuration_are_independent",
    },
    Property {
        // A backfill page never indexes more documents than the configured batch.
        family: "Schema-evolution operations in the core",
        name: "INV_BatchBound / INV_SizeBound / INV_Indexed",
        axis: Tla,
        anchor: "crates/database/db/src/index/backfill.rs DB::backfill_batches; crates/database/db/src/index/pages.rs DB::run_page, PageAttempt::run",
        model_ref: "MC_BackfillPageSize_{Green,Green_Large,Red_Uncapped}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/index/create.rs create_index_honors_a_smaller_backfill_batch",
    },
    Property {
        // Doubling and halving keep a backfill page within the batch limit.
        family: "Schema-evolution operations in the core",
        name: "BackfillPageSize.grow_le_limit / grow_le_pageItems / shrink_le_limit / shrink_pos",
        axis: Lean,
        anchor: "crates/database/db/src/index/backfill.rs DB::backfill_batches; crates/database/db/src/index/pages.rs DB::run_page, PageAttempt::run",
        model_ref: "BackfillPageSize (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/index/create.rs create_index_honors_a_smaller_backfill_batch",
    },
    Property {
        // A partially transformed document remains at its source version so
        // a lens registered later still runs.
        family: "Schema-evolution operations in the core",
        name: "INV_NoPartialStamp",
        axis: Tla,
        anchor: "crates/database/db/src/definition/lens.rs migration_path_transforms; crates/database/db/src/definition/migration/helpers.rs migrate_to_active; crates/database/db/src/definition/migration/reindex/page.rs ReindexPage::walk",
        model_ref: "MC_PartialLensPath_{Green,Red_Partial}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/issues/t_3044.rs",
    },
    Property {
        // The completeness guard holds only when every hop has a lens.
        family: "Schema-evolution operations in the core",
        name: "PartialLensPath.partial_not_materialized / empty_not_materialized / missing_hop_not_materialized / filled_hop_materialized",
        axis: Lean,
        anchor: "crates/database/db/src/definition/lens.rs migration_path_transforms; crates/database/db/src/definition/migration/reindex/page.rs ReindexPage::walk",
        model_ref: "PartialLensPath (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/issues/t_3044.rs",
    },
    Property {
        // Removing a transform must not invert native documents.
        family: "Schema-evolution operations in the core",
        name: "INV_NativePreserved",
        axis: Tla,
        anchor: "crates/database/db/src/definition/migration/reindex/page.rs ReindexPage::walk",
        model_ref: "MC_RemovedLensOrigin_{Green,Red_Inverse}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/updates/remove/removed_transform_reindex.rs removing_transform_preserves_old_and_new_documents",
    },
    Property {
        // Native and materialized documents can have identical stored values.
        family: "Schema-evolution operations in the core",
        name: "RemovedLensOrigin.inverse_changes_native / preserving_keeps_native / same_stored_value_different_origins",
        axis: Lean,
        anchor: "crates/database/db/src/definition/migration/reindex/page.rs ReindexPage::walk",
        model_ref: "RemovedLensOrigin (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/updates/remove/removed_transform_reindex.rs removing_transform_preserves_old_and_new_documents",
    },
    Property {
        // An explain names the direct lookup index, or the child scan index.
        family: "Schema-evolution operations in the core",
        name: "INV_NameMatches",
        axis: Tla,
        anchor: "crates/engine/query/src/plan/type_join/mod.rs scan_node_with_index_name; crates/engine/query/src/plan/type_join/type_join_one.rs explain_execute_inner",
        model_ref: "MC_ExplainIndexName_{Green,Green_Fallback,Red_Lookup}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/plan/type_join/mod.rs direct_lookup_index_takes_precedence_over_child_plan_index",
    },
    Property {
        // A lookup name takes precedence, with the child name as fallback.
        family: "Schema-evolution operations in the core",
        name: "ExplainIndexName.lookup_wins / child_is_fallback / no_index_no_name",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/type_join/mod.rs scan_node_with_index_name",
        model_ref: "ExplainIndexName (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/plan/type_join/mod.rs direct_lookup_index_takes_precedence_over_child_plan_index",
    },
    Property {
        // #2379: an index answers queries only while no reindex is owed;
        // schema changes and merges that store a document off the active
        // version across a lens owe a fresh record, and a rebuild clears only
        // the record it started from. Main before the fix refused every index
        // once a lens existed (Red_LensGate). A query's index scan reads the
        // owed record again in its own transaction and re-plans to a
        // collection scan when one stands, so a merge that commits between
        // the plan and the scan cannot make it miss a document (Red_TrustPlan).
        family: "Schema-evolution operations in the core",
        name: "INV_IndexMatchesReads / INV_SettledIndexAnswers / INV_ScanMatchesReads",
        axis: Tla,
        anchor: "crates/database/db/src/definition/migration/reindex/owed.rs owe_reindex, clear_owed_reindex; crates/database/db/src/collection/mod.rs queryable, Collection::validate_write_definition_read; crates/database/db/src/merge/merge_handler/stale_version.rs DbMergeHandler::owe_reindex_off_active_version; crates/engine/query/src/planner/builder/index_methods.rs try_select_index; crates/database/db/src/read/lensed/autocommit/scan.rs get_by_index_scan_inner; crates/engine/query/src/runner/query/select.rs execute_select_internal",
        model_ref: "MC_LensIndexAnswer_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/merge/plan_scan_race.rs",
    },
    Property {
        // #3052: the reindex a schema change owes fixes only the index and
        // leaves each document stored as written, so a lens added or removed
        // afterwards still applies to it as it stands (Red_WalkStamps).
        family: "Schema-evolution operations in the core",
        name: "INV_ReadsFollowWrites",
        axis: Tla,
        anchor: "crates/database/db/src/definition/migration/reindex/mod.rs DB::rebuild_settling; crates/database/db/src/definition/migration/reindex/page.rs ReindexPage::walk; crates/database/db/src/definition/patch/in_place.rs update_version_in_place",
        model_ref: "MC_LensIndexAnswer_{Green,Red_WalkStamps}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/migrations/identity_settlement.rs identity_settlement_before_transform_should_apply_later_migration",
    },
    Property {
        // #3052: a materialization never resumes an owed reindex, a rebuild
        // that writes values back resumes only a record that does too, and a
        // resumed page walks the way its record says.
        family: "Schema-evolution operations in the core",
        name: "INV_RebuiltAll",
        axis: Tla,
        anchor: "crates/database/db/src/definition/migration/reindex/mod.rs DB::reindex_in_pages; crates/database/db/src/definition/migration/reindex/page.rs ReindexPage::step; crates/database/db/src/definition/migration/reindex/progress.rs read",
        model_ref: "MC_MaterializeResume_{Green,Red_Resume,Red_ResumeAnyMode,Red_SettleIgnoresMode}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/index/deferred.rs materializing_after_a_stopped_settlement_advances_every_document, reindexing_with_migrations_after_a_stopped_settlement_writes_back_every_document",
    },
    Property {
        // A walk from the start saves every document; one resumed from a
        // settlement's cursor misses those the settlement walked. The resume
        // decision reuses a record only for a rebuild it already serves.
        family: "Schema-evolution operations in the core",
        name: "MaterializeResume.start_over_saves_all / resume_misses / reuses_serves",
        axis: Lean,
        anchor: "crates/database/db/src/definition/migration/reindex/mod.rs DB::reindex_in_pages",
        model_ref: "MaterializeResume (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/index/deferred.rs materializing_after_a_stopped_settlement_advances_every_document, reindexing_with_migrations_after_a_stopped_settlement_writes_back_every_document",
    },
    Property {
        // A counter increment from a peer still at the source schema version
        // applies to that source projection, then the result migrates once.
        // A lens with no inverse cannot give that projection back, so the
        // increment is added to the migrated value as it is and still lands.
        // That agrees with a source-version receiver only for a lens that
        // shifts the counter or leaves it alone; a forward-only doubling lens
        // is the checked limit.
        // A whole active-document put is used for the translated result so a
        // linked non-operation field cannot make the merge skip it.
        family: "Schema-evolution operations in the core",
        name: "INV_TransformedOnce: an old-version counter increment is translated once",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/field_ops.rs counter_on_active_version, apply_field_op_once; crates/database/db/src/merge/merge_handler/composite_persist.rs persist_merged_document",
        model_ref: "MC_MigratedCounterMerge_{Green,Green_ForwardOnly,Green_Scale,Green_ScaleForwardOnly,Red_Double,Red_Stuck,Red_ScaleForwardOnly}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/issues/t_2916.rs an_old_version_counter_update_merges_through_a_lens_once, an_old_version_counter_update_merges_through_a_forward_only_lens, an_old_version_counter_update_adds_to_a_counter_a_forward_only_lens_wrote, an_old_version_counter_update_keeps_the_fields_the_lens_wrote, an_old_version_counter_update_lands_on_a_document_stored_at_the_source_version",
    },
    Property {
        // The Lean rule behind the TLA+ invariant: the source value plus the
        // peer's delta migrates once, while translating the already-migrated
        // value again can differ. Adding the delta to the migrated value
        // gives the same answer for a lens that shifts the counter or leaves
        // it alone, which is what a forward-only lens gets, and not for a
        // lens that doubles it.
        family: "Schema-evolution operations in the core",
        name: "MigratedCounterMerge.translated_once / double_apply_differs / direct_add_matches_shift / direct_add_matches_untouched / direct_add_misses_scale",
        axis: Lean,
        anchor: "crates/database/db/src/merge/merge_handler/field_ops.rs counter_on_active_version, apply_field_op_once; crates/database/db/src/merge/merge_handler/composite_persist.rs persist_merged_document",
        model_ref: "MigratedCounterMerge (lake build)",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/issues/t_2916.rs an_old_version_counter_update_merges_through_a_lens_once, an_old_version_counter_update_merges_through_a_forward_only_lens, an_old_version_counter_update_adds_to_a_counter_a_forward_only_lens_wrote, an_old_version_counter_update_keeps_the_fields_the_lens_wrote, an_old_version_counter_update_lands_on_a_document_stored_at_the_source_version",
    },
    Property {
        // #2802: a rebuild a migration's unique clash stops writes its
        // failure onto the owed record of its own token and drops its
        // progress; owing again starts without one, a finishing rebuild
        // removes only its own record, writers skip the failed index, and a
        // retry removes the failure and clears before it walks. The index
        // listing shows that failure as an errored backfill.
        family: "Schema-evolution operations in the core",
        name: "INV_FailureIsCurrent / INV_SettledNotFailed / INV_FailedRefusesNoWrite / INV_SettledIsExact",
        axis: Tla,
        anchor: "crates/database/db/src/definition/migration/reindex/owed.rs owe_reindex, owe_full_reindex, record_failure, retry_failed, owed_status, owed_failure, clear_owed_reindex; crates/database/db/src/definition/migration/reindex/page.rs ReindexPage::step; crates/database/db/src/definition/migration/reindex/mod.rs DB::reindex_in_pages; crates/database/db/src/definition/migration/reindex/failure.rs DB::record_failure; crates/database/db/src/collection/index_status.rs IndexStatuses::takes_writes, IndexStatuses::rebuilds; crates/database/db/src/collection/mod.rs Collection::with_reindex_owed, Collection::with_current_index_actions; crates/database/db/src/database/action.rs index_listing_executions",
        model_ref: "MC_ReindexFailureListing_{Green,Red_NoTokenCheck,Red_KeepFailureOnOwe,Red_NoFinishTokenCheck,Red_KeepProgressOnStop,Red_KeepFailureOnRetry,Red_WritersIgnoreFailure}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/migrations/query/with_unique_index.rs migration_giving_two_documents_one_unique_value_fails_the_index, switching_back_after_a_unique_clash_rebuilds_the_index",
    },
    Property {
        // #2802: the owed record's failure operations: owing lists nothing, a
        // failure under the record's token lists, one under another token
        // changes nothing, clearing lists nothing and under another token
        // changes nothing, a listed failure always sits on an owed record,
        // writers skip exactly the failed index, and a retry under the
        // record's token has them maintain every index again.
        family: "Schema-evolution operations in the core",
        name: "ReindexFailureListing.owe_lists_nothing / record_own_token_lists / record_other_token_unchanged / clear_own_token_lists_nothing / clear_other_token_unchanged / failed_index_takes_no_writes / other_index_takes_writes / retry_own_token_takes_writes / retry_keeps_token / owe_takes_writes / listed_needs_record",
        axis: Lean,
        anchor: "crates/database/db/src/definition/migration/reindex/owed.rs record_failure, retry_failed, owed_status, owed_failure, clear_owed_reindex; crates/database/db/src/collection/index_status.rs IndexStatuses::takes_writes",
        model_ref: "ReindexFailureListing (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/migrations/query/with_unique_index.rs migration_giving_two_documents_one_unique_value_fails_the_index",
    },
    Property {
        // A changed field's block may omit its name, kind or CRDT type; an
        // omitted member keeps what the field it replaces holds, so a partial
        // block from a peer never renames a field or resets its CRDT type.
        family: "Schema-evolution operations in the core",
        name: "FieldDefinitionOverlay.overlay_keeps_absent / overlay_states_present / initial_default / oldOverlay_renames",
        axis: Lean,
        anchor: "crates/database/db/src/merge/merge_handler/definition.rs DbMergeHandler::field_definition_to_description, DbMergeHandler::process_collection_definition_delta; crates/foundation/defra-core/src/block_delta.rs FieldDefinitionDeltaPayload",
        model_ref: "FieldDefinitionOverlay (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/merge/field_definition_overlay.rs a_partial_field_block_keeps_the_name_and_crdt_the_field_holds",
    },
];
