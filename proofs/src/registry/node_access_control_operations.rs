use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, acp, zanzibar, http, cli, ffi, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Node access control operations",
        name: "INV_NoStatusWithoutPermission / INV_NoDisableWithoutPermission / INV_NoReEnableWithoutStoredPermission / INV_NoGrantUnlessAllChecksPass / INV_NoChangeUnlessConfigured / INV_RestartKeepsStatus / INV_NoSilentNoOp / INV_GoOrder / INV_RefusedWhenGoRefuses",
        axis: Tla,
        anchor: "crates/database/db/src/access/nac_ops/mod.rs DB::nac_status_as, DB::disable_nac_as, DB::re_enable_nac_as, DB::add_nac_actor_relationship_as, DB::delete_nac_actor_relationship_as, DB::change_nac_relationship; crates/database/db/src/nac/toggle.rs NacManager::decide_toggle, NacManager::require; crates/database/db/src/nac/write.rs NacManager::decide_relationship, NacTarget::parse; crates/database/db/src/nac/mod.rs NacManager::initialize; crates/engine/acp/src/nac/node_acp/operations.rs NodeACP::authorize_change",
        model_ref: "MC_NodeAcpOps_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/legacy/nac/core_operations.rs nac_core_operations_gate_test; crates/database/db/tests/nac/tests.rs test_nac_manager_disable_reenable, test_nac_manager_permission_check, an_empty_target_is_refused_and_never_reaches_the_wildcard",
    },
    Property {
        // A NAC relationship change refuses an empty target with Go's
        // ErrRelationshipTargetActorEmpty, after the identity and before the
        // relation, on add and delete alike, so it never reaches `*`.
        family: "Node access control operations",
        name: "empty_target_never_changes / empty_target_is_refused_as_go / identity_is_checked_before_the_target / delete_of_a_non_did_finds_nothing",
        axis: Lean,
        anchor: "crates/database/db/src/nac/write.rs NacManager::decide_relationship, NacTarget::parse; crates/database/db/src/access/nac_ops/mod.rs DB::change_nac_relationship",
        model_ref: "NacRelationship (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Node access control operations",
        name: "INV_RaceNoChangeWithoutPermission / INV_RaceOneWinner / INV_RaceLoserHearsAlready",
        axis: Tla,
        anchor: "crates/database/db/src/nac/toggle.rs NacManager::toggle_as, NacManager::decide_toggle; crates/engine/acp/src/nac/node_acp/transaction.rs NodeACP::transact; crates/database/db/src/nac/write.rs NacManager::in_write, NacManager::decide_relationship; crates/engine/acp/src/zanzibar/store/persistent.rs PersistentZanzibarStore::transact; crates/database/db/tests/access/nac_toggle_race.rs",
        model_ref: "MC_NodeAcpOps_{Race_Green,Red_SplitScope,Red_OutsideGuard,Red_NoRetry}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/nac_toggle_race.rs of_two_disables_one_wins_and_the_other_is_already_disabled",
    },
    Property {
        family: "Node access control operations",
        name: "INV_RelNoChangeWhileOff / INV_RelOffHearsGo",
        axis: Tla,
        anchor: "crates/engine/acp/src/nac/node_acp/transaction.rs NodeACP::transact; crates/database/db/src/nac/write.rs NacManager::in_write, NacManager::decide_relationship; crates/database/db/src/access/nac_ops/mod.rs DB::change_nac_relationship; crates/database/db/tests/access/nac_toggle_race.rs",
        model_ref: "MC_NodeAcpOps_{Rel_Green,Red_RelOutsideGuard}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/access/nac_toggle_race.rs a_disable_that_commits_first_refuses_the_relationship_with_gos_error",
    },
    Property {
        family: "Node access control operations",
        name: "disable_turns_off / re_enable_turns_on / re_enable_undoes_disable / toggles_keep_grants / writes_only_when_allowed / writes_only_when_configured / disable_writes_only_from_on / re_enable_writes_only_from_off / re_enable_checks_the_caller_first / rerun_after_a_win_hears_already / enable_writes_only_when_not_configured / enable_refuses_a_disabled_nac / enable_leaves_a_disabled_store / startup_keeps_a_disabled_nac_off",
        axis: Lean,
        anchor: "crates/engine/acp/src/nac/node_acp/mod.rs NodeACP::load; crates/engine/acp/src/nac/node_acp/lifecycle.rs NodeACP::disable, NodeACP::re_enable, NodeACP::enable; crates/database/db/src/nac/toggle.rs NacManager::decide_toggle; crates/database/db/src/nac/mod.rs NacManager::initialize",
        model_ref: "NacToggle (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A document write or a truncate checks `get-collection` and then
        // its own permission, in Go's order, inside its transaction, and a
        // call that names no identity acts as no one, never as the node.
        // The query runner's pre-check (the core's autocommit check, on
        // every surface) reads, in the same order, a snapshot of the grants
        // swapped in before any NAC write returns.
        family: "Node access control operations",
        name: "INV_NoEffectWithoutPermission / INV_RefusalNamesGoFirst / INV_EdgeSeesReturnedRevoke",
        axis: Tla,
        anchor: "crates/engine/acp/src/nac/permission.rs NodePermission::go_order; crates/engine/acp/src/nac/node_acp/operations.rs NodeACP::check_in_order, NodeACP::check_collection_in_order; crates/building-blocks/zanzibar/src/engine/mod.rs PermissionEngine::check_in_order; crates/database/db/src/nac/trait_impl.rs decide_in_txn, decide_bound_in_txn, decide_collection_in_txn, decide_collection_bound_in_txn; crates/database/db/src/access/nac.rs check_node_access_as, check_node_access_in_txn, check_node_permissions_in_txn, check_collection_access_as, check_collection_access_in_txn, check_collection_permissions_in_txn; crates/database/db/src/write/autocommit/batch.rs check_attempt_node_access; crates/database/db/src/txn/registry/indexes.rs check_access_in, add_encrypted_index_in_txn_for, delete_encrypted_index_in_txn_for, encrypted_indexes_in_txn_for, all_encrypted_indexes_in_txn_for; crates/database/db/src/collection/encrypted_index.rs DB::add_encrypted_index_as, DB::delete_encrypted_index_as, DB::encrypted_indexes_as, DB::all_encrypted_indexes_as; crates/engine/query/src/runner/turn.rs refused_by_node_access, lent_scoped_permission; crates/entry-points/defra-node/src/ops/request.rs admitted_caller, txn_owner; crates/engine/query/src/runner/executor.rs check_nac, check_nac_scoped; crates/database/db/src/nac/mod.rs NacManager::check_permission, NacManager::decide_collection; crates/database/db/src/nac/edge.rs refresh_edge, refresh_edge_on_commit, refresh_guard, RefreshGuard, reload_after_commit, EdgeGrants::publish, EdgeSnapshot::check, check_all, decide, held; crates/engine/acp/src/nac/node_acp/snapshot.rs copy_into; crates/database/db/src/nac/write.rs in_write; crates/database/db/src/nac/mod.rs initialize, enable, purge; crates/entry-points/defra-node/src/node_builder.rs NodeBuilder::build",
        model_ref: "MC_NacOrder_{Green,Red_SkipGet,Red_OwnFirst,Red_AnonAsNode,Red_OutsideTxn,Red_EdgeOwnOnly,Red_StaleEdge,Red_NoWithdraw}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/cli/src/nac_adapter_tests.rs a_returned_revocation_refuses_the_next_edge_check, the_snapshot_decides_every_permission_as_the_engine_does; crates/database/db/tests/nac/dropped_write.rs a_revoke_dropped_after_its_commit_still_checks_the_edge; crates/database/db/tests/nac/transaction_scope.rs one_decision_names_the_first_permission_missing",
    },
    Property {
        // #3716, #2611, defra.acp.nac_core_decision: the database core makes
        // the one node-access decision for every surface (embedded, FFI,
        // CLI, HTTP GraphQL and REST, subscriptions), autocommit and an
        // explicit transaction alike, the node's own identity holding every
        // permission; the HTTP server only authenticates; a request in an
        // explicit transaction reads the grants in it, so a revoke before its
        // commit fails the commit; a refused subscription sends its refusal
        // as its only result and ends.
        family: "Node access control operations",
        name: "INV_NoEffectWithoutPermission / INV_OneDecision / INV_RefusedStreamEnds: every surface gets the core's one node-access decision",
        axis: Tla,
        anchor: "crates/database/db/src/access/nac.rs DB::check_node_access_as, DB::check_node_access_in_txn, DB::decide_node_permissions_in_txn, DB::check_collection_access_as, DB::check_collection_access_in_txn, DB::decide_collection_permissions_in_txn; crates/database/db/src/txn/registry/mod.rs DbTransactionRegistry::check_node_access_in_txn_as, DbTransactionRegistry::check_collection_access_in_txn_as; crates/database/db/src/txn/registry/lifecycle.rs check_node_access_as, check_collection_access_as; crates/engine/query/src/runner/executor.rs check_nac, check_nac_scoped, permission_for_operation; crates/engine/query/src/runner/nac_scope.rs checks_for_operation; crates/engine/query/src/runner/turn.rs turn_node_permission, lent_scoped_permission; crates/database/db/src/read/lensed/fetcher/mod.rs LensedDocFetcher::check_node_permissions, LensedDocFetcher::check_collection_permissions, LensedDocFetcher::dac_bypass; crates/engine/query/src/rest/operations.rs RestOperationsImpl::check_read_access; crates/database/db/src/block/verify.rs authorized_signed_block_bytes_as, check_signature_access; crates/surfaces/http/src/auth_middleware.rs auth_middleware; crates/surfaces/http/src/query_context.rs check_node_access; crates/engine/query/src/subscription.rs OpenFailure",
        model_ref: "MC_NodeAccessCore_{Green,Red_SurfaceOnlyCheck,Red_TxnSkipsCheck,Red_TxnReadsOutside,Red_RunnerOwnCheck,Red_TxnNoNodeBypass,Red_SubscriptionKeepsOpen}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // #3716, defra.acp.nac_core_decision: the surface takes no part in
        // the decision; a transaction that sees the committed grants answers
        // as autocommit; the node is never refused; a refusal is Go's first
        // missing permission; a landed write held its permissions at commit;
        // a REST read and a signed-block read are decided in Go's order; a
        // refused subscription sends only its refusal.
        family: "Node access control operations",
        name: "NodeAccessCore.same_answer_on_every_surface / txn_answers_as_autocommit / node_always_allowed / refusal_is_first_missing / landed_write_holds_at_commit / rest_read_refused_get_collection_first / signed_block_needs_verify_signature / refused_stream_is_only_its_refusal",
        axis: Lean,
        anchor: "crates/database/db/src/access/nac.rs DB::check_node_access_as, DB::check_node_access_in_txn, DB::decide_node_permissions_in_txn, DB::check_collection_access_as, DB::check_collection_access_in_txn, DB::decide_collection_permissions_in_txn; crates/engine/query/src/runner/executor.rs check_nac, check_nac_scoped; crates/engine/query/src/rest/operations.rs RestOperationsImpl::check_read_access; crates/database/db/src/block/verify.rs check_signature_access; crates/engine/query/src/subscription.rs OpenFailure",
        model_ref: "NodeAccessCore (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A database transaction that commits a NAC tuple write (through a
        // projector or a source grant) rebuilds the edge snapshot at commit;
        // one that writes none registers nothing and rebuilds nothing. A
        // savepoint rolled back drops the registrations made after it.
        family: "Node access control operations",
        name: "INV_RebuiltAfterNacWrite / INV_NoRebuildWithoutNacWrite",
        axis: Tla,
        anchor: "crates/engine/acp/src/zanzibar/store/transaction.rs written; crates/engine/datastore/src/multistore.rs node_access_written, NodeAccessWrites; crates/database/db/src/nac/edge.rs EdgeRefreshOwed, refresh_edge_on_commit; crates/database/db/src/database/mod.rs new_db_txn; crates/engine/storage/src/corekv/callbacks.rs TxnCallbacks::mark, TxnCallbacks::truncate",
        model_ref: "MC_NacEdgeRefreshOnWrite_{Green,Red_EveryWrite,Red_KeepOnRollback}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/acp/tests/integration/node_access_writes.rs only_node_policy_writes_owe_the_edge_refresh; crates/entry-points/defra-node/tests/unit/document_projector.rs raw_document_mutations_stage_sources_in_the_same_transaction",
    },
    Property {
        family: "Node access control operations",
        name: "goOrder_collection_write / goOrder_alone / firstMissing_none_iff / firstMissing_some / allowed_needs_both / refused_get_collection_first / no_bypass_when_off / no_bypass_anonymous / no_bypass_when_denied / bypass_iff_held",
        axis: Lean,
        anchor: "crates/engine/acp/src/nac/permission.rs NodePermission::go_order; crates/engine/acp/src/nac/node_acp/operations.rs NodeACP::check_in_order, NodeACP::check_collection_in_order; crates/building-blocks/zanzibar/src/engine/mod.rs PermissionEngine::check_in_order; crates/database/db/src/access/nac.rs check_node_access_as, check_node_access_in_txn, check_node_permissions_in_txn, check_collection_access_as, check_collection_access_in_txn, check_collection_permissions_in_txn; crates/engine/query/src/runner/turn.rs refused_by_node_access, lent_scoped_permission; crates/database/db/src/read/lensed/fetcher/mod.rs dac_bypass; crates/foundation/defra-core/src/request_context.rs RequestContext::with_dac_bypass_denied; crates/surfaces/p2p-adapter/src/pinc.rs PincP2PAdapter::check_nac",
        model_ref: "NacOrder (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A collection is its own NAC object, keyed by its stable collection
        // ID, whose parent is implicitly the node: one decision is the node
        // arm first and then the collection's own relations, `owner` and
        // `reader`. The owner holds every collection permission and a
        // reader the reads alone. The creator's owner tuple is written in
        // the collection's transaction and the collection's relations are
        // removed in the delete's. A patch that replaces every old version
        // clears those relations and records the eligible caller as owner
        // in one commit; a surviving old version keeps the owner and every
        // reader. The node's identity and an anonymous caller get no owner
        // tuple, and an add needs the node's `create-collection`
        // or `patch-collection`. A committed yes obeyed the relations that
        // allow it, a caller they allow is never refused, a reader neither
        // deletes the collection nor grants a relation (the owner and a node
        // admin grant `reader`), a committed decision read the tuples in its
        // own transaction, so a revoke that lands first aborts it, and
        // revoking a DID's node `admin` relation clears the ownership it
        // holds on its collection in the same step. It is also checked in
        // every state, not only at a commit: a reader never writes or
        // patches but reads, an identity with no relation has no collection
        // arm, the owner holds every permission, no relation is stored for
        // `*`, and no `owner` is stored by the call. The call may name
        // `owner` and `*`, so their refusals are modeled. A node permission
        // stored for `*` authorizes every DID, as the store's direct check
        // accepts the wildcard subject for any subject. `add-view` needs
        // `read-document` on each source collection, which is a second check
        // on the source's own object. Two grants or revokes may run at once:
        // each reads its granter's authority inside the write that stores the
        // relation, so one whose authority a concurrent revoke took loses its
        // commit and is decided again. `writer` and `manager` are dropped for
        // now.
        family: "Node access control operations",
        name: "INV_OwnerMatchesCreator / INV_NoStaleYes / INV_CommittedIsBounded / INV_NoWrongRefusal / INV_Isolation / INV_DeleteIsOwnersOnly / INV_AddAuthorized / INV_DeleteClearsRelations / INV_ReplacementStartsFresh / INV_SiblingKeepsRelations / INV_GrantsByAuthority / INV_NoWildcardRelation / INV_OwnerNeverGranted / INV_AdminRevokeClearsOwner / INV_NoStaleGrant",
        axis: Tla,
        anchor: "crates/engine/acp/src/nac/policy.rs create_node_policy; crates/engine/acp/src/nac/permission.rs NodePermission; crates/engine/acp/src/nac/node_acp/operations.rs NodeACP::check_collection_in_order, NodeACP::remove_admin, NodeACP::remove_admin_in_write, NodeACP::clear_collection_ownership, record_collection_owner, clear_collection_relations; crates/database/db/src/collection/ops/add/mod.rs DB::add_collection, DB::add_collection_with, DB::check_collection_patch, DB::require_add_permission_in_txn; crates/database/db/src/collection/ops/add/if_missing.rs DB::add_collections_prepared, attempt_beside; crates/database/db/src/collection/ops/create.rs create_collections_atomic, stage_beside; crates/database/db/src/collection/ops/delete.rs delete_collection_as, delete_collections_as, delete_one_collection; crates/database/db/src/collection/ops/version.rs stage_active_collection_version, delete_collection_version_as, delete_collection_versions_batch_as, delete_collection_version_with_txn, DeleteVersions::delete_selected_versions; crates/database/db/src/txn/registry/collections.rs delete_collections_in_txn_as; crates/database/db/src/txn/registry/schemas.rs add_collection; crates/surfaces/http/src/handlers/collections.rs delete_collections_by_names; crates/entry-points/cli/src/commands/client/collection/document.rs CollectionDeleteArgs::execute; crates/database/db/src/access/nac.rs check_node_access_as, check_node_access_in_txn, decide_node_permissions_in_txn, check_collection_access_as, check_collection_access_in_txn, check_collection_permissions_in_txn, decide_collection_permissions_in_txn, check_any_node_access_as, check_any_node_permission_in_txn, record_collection_owners_in_txn, CollectionTxnAuth::clear_relations_in_txn; crates/database/db/src/definition/patch/mod.rs patch_collection_with_txn, record_replacement_owners; crates/database/db/src/definition/patch/store.rs; crates/database/db/src/definition/migration/set.rs set_migration_as, set_migration_in_txn_as, check_migration_access_in_txn; crates/database/db/src/nac/mod.rs NacManager::check_any_permission, NacManager::decide_collection; crates/database/db/src/nac/trait_impl.rs record_collection_owners_in_txn, clear_collection_relations_in_txn, decide_collection_in_txn, decide_collection_bound_in_txn; crates/database/db/src/nac/write.rs NacManager::decide_relationship, NacManager::change_relationship_as, NacManager::in_write; crates/database/db/src/access/nac_ops/mod.rs add_nac_actor_relationship_as, delete_nac_actor_relationship_as; crates/engine/query/src/runner/turn.rs lent; crates/engine/query/src/runner/nac_scope.rs checks_for_operation; crates/building-blocks/zanzibar/src/engine/evaluate.rs PermissionEngine::evaluate_expr_inner; crates/building-blocks/zanzibar/src/store/traits.rs objects_with_relation_subject, store_relationship_index, delete_relationship_index; crates/engine/acp/src/zanzibar/store/mod.rs indexed; crates/building-blocks/zanzibar/src/types/relationship.rs Relationship::subject_index_key, Relationship::subject_index_prefix; crates/building-blocks/zanzibar/src/engine/mod.rs PermissionEngine::check_any",
        model_ref: "MC_CollectionOwnership_{Green,Red_OwnerOutsideTxn,Red_SkipNodeArm,Red_SkipOwnerArm,Red_NoRevalidate,Red_KeepOwnerOnDelete,Red_KeepRelationsOnDelete,Red_SplitReplacement,Red_KeepReplacementReaders,Red_ClearSibling,Red_OwnSibling,Red_OwnUnmatchedRemoval,Red_ReaderWrites,Red_ReaderPatches,Red_ReaderDeletes,Red_ReaderGrants,Red_WildcardGrant,Red_OwnerGrantable,Red_AddUnchecked,Red_KeepOwnerOnAdminRevoke,Red_RelAuthorityOutsideTxn,Red_NodeOwnsItsCollection,Red_NoReaddAdd,Red_SplitAdminRevoke}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/nac/collection_owner.rs replacement_patch_records_only_the_creator_in_the_patch_transaction, patching_a_surviving_sibling_preserves_every_relation; crates/database/db/tests/nac/collection_scope.rs; crates/engine/acp/tests/integration/admin_revoke_atomic.rs; crates/engine/acp/tests/integration/collection_scope_eval.rs; tools/integration-test/tests/testo/acp/nac/collection_grants/replacement.rs replacing_all_versions_transfers_ownership_and_drops_readers, keeping_a_version_preserves_the_owner_and_readers",
    },
    Property {
        family: "Node access control operations",
        name: "node_grant_works / nothing_without_grant_or_relation / owner_holds_every / reader_holds_only_reads / reader_alone_reaches_only_reads / reader_cannot_update_a_document / reader_cannot_delete_a_document / reader_cannot_patch_the_collection / reader_cannot_list_an_index / reader_cannot_add_an_index / reader_cannot_add_an_encrypted_index / reader_cannot_set_a_migration / reader_cannot_truncate_the_collection / reader_cannot_delete_the_collection / owner_deletes_the_collection / may_grant_iff / nobody_grants_the_owner / nobody_targets_the_wildcard / readers_and_strangers_grant_nothing / owner_and_admin_grant_a_reader / delete_asks_the_nodes_patch_permission / order_only_affects_cost / one_parent_tuple_arrow / no_parent_tuple_grants_only_relations / answer_found_is_may_grant / outsiders_cannot_tell_unreadable_from_missing / owner_and_admin_hear_the_read_error / an_unnamed_owner_is_not_told / the_owner_of_a_missing_collection_is_refused / unreadable_never_allows / writing_on_the_index_id_changes_an_unreadable_collection / leaky_lets_a_stranger_tell / owner_from_definition_is_not_told / picking_a_claimant_lets_a_stranger_tell / the_scan_never_names_a_rival / a_rival_claimant_names_none / a_damaged_claimant_names_none / orphan_entries_are_skipped / the_own_entry_names_the_collection / a_rival_owner_is_not_recognised / a_rival_or_damaged_claimant_leaves_the_owner_unnamed / skipping_a_damaged_claimant_names_the_version / an_anonymous_lookup_does_not_scan / red_scan_for_everyone_reads_for_the_anonymous",
        axis: Lean,
        anchor: "crates/engine/acp/src/nac/policy.rs create_node_policy, create_collection_resource; crates/engine/acp/src/nac/permission.rs NodePermission; crates/engine/acp/src/nac/node_acp/operations.rs NodeACP::check_collection_in_order, NodeACP::store_collection_reader_in_write, NodeACP::delete_collection_reader_in_write; crates/database/db/src/access/nac.rs check_node_access_as, check_node_access_in_txn, check_collection_access_as, check_collection_access_in_txn; crates/database/db/src/nac/mod.rs NacManager::decide_collection; crates/database/db/src/nac/write.rs NacManager::decide_relationship, NacManager::decide_collection_relationship, collection_target, NacCollectionLookup; crates/database/db/src/access/nac_ops/mod.rs add_nac_actor_relationship_as, delete_nac_actor_relationship_as, add_nac_collection_relationship_as, delete_nac_collection_relationship_as, change_nac_collection_relationship_with_txn; crates/building-blocks/zanzibar/src/engine/evaluate.rs PermissionEngine::evaluate_expr_inner; crates/building-blocks/zanzibar/src/expression/mod.rs RelationExpression::FixedTargetUserset, RelationExpression::fixed_target_userset; crates/database/db/src/txn/mod.rs DbTxn::collection_id_from_indexes",
        model_ref: "NacCollectionScope (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/acp/tests/integration/collection_scope_eval.rs; crates/database/db/tests/nac/collection_scope.rs; crates/database/db/tests/nac/collection_grants.rs an_anonymous_refusal_does_not_scan_the_version_index",
    },
    Property {
        // A node that ran an older build has a NAC policy body without the
        // `collection` resource. At start it publishes the current body for
        // decisions and rewrites the stored body in one write of the body key,
        // leaving every relationship tuple, the status and the owner alone; a
        // body already current is not written again, and a node whose NAC was
        // never configured stores no policy, and a stored body that does not
        // parse as a policy is refused, never overwritten. The nine configs
        // run the real rewrite (GREEN) and eight buggy ones: dropping the
        // tuples, clearing the body before writing it, stamping the
        // status/owner again, clearing the status/owner, rewriting an
        // already-current body, committing a write without checking the body
        // read (a start that lost to a rival writes again), writing a body
        // over an absent key, and writing over a body that does not parse.
        // The invariants read how the store began, not its status now.
        // Tested in process (an old body can be seeded there; testo cannot
        // write one) and across a restart in testo.
        family: "Node access control operations",
        name: "INV_GrantsSurvive / INV_BodyAlwaysPresent / INV_StatusAndOwnerKept / INV_Idempotent / INV_NeverConfiguredStoresNothing / INV_UnparsedBodyKept: the startup policy rewrite keeps every grant, never leaves the body absent, changes neither status nor owner, writes a current body once, writes no body on a never-configured store, and never overwrites a stored body that does not parse",
        axis: Tla,
        anchor: "crates/engine/acp/src/nac/node_acp/mod.rs NodeACP::load, NodeACP::upgrade_policy; crates/engine/acp/src/zanzibar/store/transaction.rs TransactionZanzibarStore::replace_policy; crates/engine/acp/src/zanzibar/store/persistent.rs PersistentZanzibarStore::replace_policy; crates/database/db/src/nac/mod.rs NacManager::initialize; crates/database/db/src/nac/write.rs NacManager::in_write",
        model_ref: "MC_NacPolicyUpgrade_{Green,Red_DropGrants,Red_TornWrite,Red_ResetStatus,Red_ClearStatus,Red_RewriteAgain,Red_BlindCommit,Red_WriteAbsent,Red_OverwriteUnparsed}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A read whose bypass the engine resolves bypasses document access
        // control exactly when node access control is on and grants the
        // caller `bypass-dac`, decided at the read's own snapshot, and its
        // caller did not deny it the bypass. A bypass the caller set on the
        // request (`RequestContext::with_dac_bypass`) is honoured as set,
        // without the engine consulting node access control. Every path
        // honours the decided bypass: queries, commits, aggregates, version
        // and subscription reads, explain and writes. A write decides it for
        // the request's own caller, never the default identity, and an
        // attempt that decides another bypass than its documents were
        // prepared under ends and is prepared again under its decision.
        family: "Node access control operations",
        name: "INV_BypassOnlyWhenGranted / INV_BypassWhenGranted / INV_DeniedNeverBypasses",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/turn.rs lent; crates/database/db/src/read/lensed/fetcher/mod.rs dac_bypass; crates/database/db/src/collection/acp.rs check_doc_permission_as_acp; crates/foundation/defra-core/src/request_context.rs RequestContext::with_dac_bypass_denied, RequestContext::with_dac_bypass; crates/engine/query/src/runner/dac_bypass.rs QueryRunner::dac_bypassed, QueryRunner::with_decided_dac_bypass, QueryRunner::with_attempt_dac_bypass; crates/engine/query/src/runner/prepare.rs QueryRunner::prepare_mutations, QueryRunner::prepare_mutations_again; crates/engine/query/src/prepared.rs PreparedDacBypass, PreparedDacBypass::stale; crates/engine/query/src/runner/executor.rs QueryRunner::resolve_retry_input; crates/database/db/src/read/lensed/autocommit/mod.rs LensedAutoCommitFetcher::dac_bypass; crates/engine/query/src/runner/mutation.rs QueryRunner::execute_parsed_mutations, QueryRunner::check_doc_access_for_read, QueryRunner::check_doc_access_prepared; crates/engine/query/src/runner/explain/mutation.rs QueryRunner::execute_mutations_explain; crates/engine/query/src/plan/permission_filter.rs AcpReadCheck::allows",
        model_ref: "MC_NacDacBypass_{Green,Red_NacOff,Red_Never,Red_Live,Red_IgnoreDenial,Red_SomePaths,Red_StalePrep,Red_DefaultIdentity}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A request that names several collections — a multi-collection patch
        // or delete, a version delete whose set expands to the parent's
        // `@chunk` collections, or `set-migration`'s source and destination —
        // decides every target before writing. Two rules share that skeleton
        // and differ in what they write and in one denial: a delete authorizes
        // and writes its whole set; a migration authorizes source and
        // destination but writes only the destination's edge. A target that
        // names no stored version has no collection arm and is decided on the
        // node object, so a migration with one known side decides that side on
        // its collection and needs `set-migration` node-wide for the unknown
        // side, and one with no known side is decided on the node alone
        // (INV_UnknownNeedsNode). A request's write set is its own: a
        // destination placeholder written on a known source's authority is a
        // write the source's decision covers. A change lands only when every
        // target's check answered yes; a refusal leaves every collection
        // unchanged, and a request never ends refused without a denial.
        family: "Node access control operations",
        name: "INV_AllOrNothing / INV_NoWriteWithoutCheck / INV_RefusalPreserves / INV_CommittedGranted / INV_Finishes / INV_RefusalHasReason / INV_UnknownNeedsNode",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/version.rs DeleteVersions::delete_selected_versions, DB::delete_collection_version_as, DB::delete_collection_versions_batch_as, DeleteVersions::check_versions_patch_access_in_txn; crates/database/db/src/collection/ops/delete.rs DB::delete_collections_as; crates/database/db/src/definition/patch/mod.rs DB::patch_collection_with_txn; crates/database/db/src/definition/migration/set.rs DB::check_migration_access_in_txn, DB::set_migration_in_txn_with_store",
        model_ref: "MC_CollectionScopeBatch_{Green,Green_Migration,Green_Unknown,Red_WriteBeforeAllChecked,Red_SkipTarget,Red_MutateOnRefusal,Red_AnyGrantSuffices,Red_RefuseWithoutReason,Red_UnknownSkipsNode}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/nac/collection_scope.rs batch_version_delete_authorizes_expanded_chunk_versions, set_migration_checks_source_destination_and_placeholder_adoption, single_version_delete_with_also_deleting_preserves_surviving_relations",
    },
];
