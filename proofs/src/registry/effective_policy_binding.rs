use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, p2p-adapter, query, schema";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Effective policy binding",
        name: "INV_ActivationRegisters / INV_OldBlockUsesActivePolicy / INV_BindingStaysActive / INV_BoundByAuthorized / INV_PublishedIsCommitted",
        axis: Tla,
        anchor: "crates/database/db/src/definition/patch/store.rs DB::store_new_version, DB::register_binding, DB::register_retained_documents_for_binding; crates/database/db/src/definition/patch/mod.rs DB::patch_collection_with_txn, DB::validate_changed, DB::validate_policy_binding, activates_stored_version, binds_new_policy, refuse_unheld_policy; crates/database/db/src/definition/patch/added.rs DB::store_added_version; crates/database/db/src/access/dac/mod.rs DB::validate_policy_attachment_in_txn; crates/database/db/src/collection/ops/lookup.rs DB::effective_policy_for_version, DB::effective_policy_for_version_in_txn; crates/database/db/src/collection/ops/version.rs DB::stage_active_collection_version; crates/surfaces/p2p-adapter/src/read_gate.rs DbBlockClassifier::attribute; crates/database/db/src/block/verify.rs load_authorized_block_signature",
        model_ref: "MC_BindExistingPolicy_{Green,Green_EmptyDeactivate,Red_ActivateBeforeRegistration,Red_PublishBeforeCommit,Red_ServeBeforePublish,Red_ServeOldVersionPolicy,Red_ActivateOld,Red_Unauthorized,Red_StaleRight,Red_AddedUnregistered,Red_StoredUnregistered,Red_StoredUnauthorized}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/tests/collection/acp.rs binding_a_policy_registers_retained_documents_in_the_new_version, binding_a_policy_refuses_an_anonymous_caller_with_documents_to_register, a_patch_binding_a_policy_on_an_empty_collection_needs_a_caller_and_a_transactional_provider, an_empty_bound_collection_reactivates_on_a_provider_that_cannot_join_the_transaction, a_bound_policy_cannot_be_replaced_or_removed; crates/database/db/tests/definition/patch_publication.rs a_binding_reaches_readers_only_when_its_commit_lands; crates/database/db/tests/nac/collection_scope.rs an_explicit_patch_rechecks_the_policy_attachment_grant_in_its_transaction, a_patch_adding_a_version_that_binds_a_policy_needs_the_attachment_grant, the_author_is_read_in_the_binding_transaction, a_change_to_the_policy_author_aborts_the_binding_commit, an_added_active_version_binding_a_policy_registers_the_retained_documents, activating_a_stored_version_that_binds_a_policy_needs_the_grant_and_protects_documents, activating_a_stored_version_keeps_the_registration_of_documents_already_registered, a_version_stored_during_an_activation_conflicts_it, an_added_active_version_is_the_only_active_version, a_retired_version_serves_no_name_after_it_was_made_active_again, a_document_created_while_a_binding_waits_to_publish_is_protected, a_patch_activating_a_stored_version_that_binds_a_policy_needs_the_grant_and_protects_documents, a_patch_cannot_activate_a_stored_version_without_the_policy_the_collection_is_bound_to, concurrent_bindings_publish_only_the_commit_that_lands; crates/database/db/tests/access/dac_policy.rs a_patch_binds_a_policy_only_the_remote_acp_holds, an_explicit_patch_refuses_a_policy_only_the_remote_acp_holds; tools/integration-test/tests/testo/acp/dac/bind_added_version.rs an_inactive_added_version_cannot_bind_a_policy, an_added_active_version_binding_a_policy_protects_the_retained_documents, an_added_active_version_with_another_name_takes_the_collections_name, a_patch_cannot_activate_a_version_naming_a_policy_the_node_does_not_hold, an_active_version_cannot_be_patched_to_name_a_policy_the_node_does_not_hold, a_patch_cannot_add_an_active_version_naming_a_policy_the_node_does_not_hold, a_patch_cannot_remove_the_policy_cid_of_a_version; crates/surfaces/p2p-adapter/src/read_gate.rs a_bound_policy_governs_blocks_retained_at_the_previous_version; tools/integration-test/tests/testo/acp/dac/bind_existing.rs binding_a_policy_keeps_existing_documents_and_protects_them; tools/integration-test/tests/testo/acp/dac/bind_existing_deactivate.rs binding_a_policy_survives_empty_collection_deactivation; crates/surfaces/p2p-adapter/src/read_gate.rs a_binding_governs_retained_blocks_while_its_publication_waits, a_failed_policy_lookup_leaves_a_retained_block_unattributable, a_failed_policy_lookup_leaves_a_retained_block_unindexed_unattributable",
    },
    Property {
        family: "Effective policy binding",
        name: "INV_PinnedReadAuthorized",
        axis: Tla,
        anchor: "crates/engine/query/src/collection_provider.rs with_effective_policy; crates/engine/query/src/runner/pinned.rs PinnedProvider::get_collection; crates/engine/query/src/txn/collections.rs TxnCollections::get_collection, TxnCollections::get_collection_by_collection_id; crates/engine/query/src/planner/builder/mod.rs Planner::acp_read; crates/database/db/src/collection/provider.rs TxnCollectionProvider::effective_policy_for_version; crates/database/db/src/collection/ops/lookup.rs DB::effective_policy_for_version; crates/engine/query/src/runner/commits.rs execute_commits_query",
        model_ref: "MC_PinReadAuthorization_{Green,Red_NoActivePolicy,Red_ProcessWidePolicy}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/src/collection/provider_policy_snapshot_tests.rs a_snapshot_before_the_binding_does_not_decide_by_it; tools/integration-test/tests/testo/txn/query_snapshot.rs selected_metadata_carries_the_policy_of_its_snapshot; tools/integration-test/tests/testo/acp/dac/bind_existing_pinned.rs a_transaction_that_saw_the_binding_gates_its_query_and_its_commits_alike, a_stranger_pinned_to_the_policy_less_version_reads_nothing, the_owner_pinned_to_the_policy_less_version_still_reads_its_row_and_commits",
    },
    Property {
        family: "Effective policy binding",
        name: "bound_active_wins / old_policy_survives_missing_active / protection_never_downgrades",
        axis: Lean,
        anchor: "crates/database/db/src/collection/ops/lookup.rs DB::effective_policy_for_version",
        model_ref: "EffectivePolicyBinding (lake build)",
        tiers: &[Contract],
        bound_by: "crates/surfaces/p2p-adapter/src/read_gate.rs a_bound_policy_governs_blocks_retained_at_the_previous_version",
    },
];
