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
        // Over HTTP the edge checks first, in the same order, from a
        // snapshot of the grants swapped in before any NAC write returns.
        family: "Node access control operations",
        name: "INV_NoEffectWithoutPermission / INV_RefusalNamesGoFirst / INV_EdgeSeesReturnedRevoke",
        axis: Tla,
        anchor: "crates/engine/acp/src/nac/permission.rs NodePermission::go_order; crates/engine/acp/src/nac/node_acp/operations.rs NodeACP::check_in_order; crates/building-blocks/zanzibar/src/engine/mod.rs PermissionEngine::check_in_order; crates/database/db/src/nac/trait_impl.rs decide_in_txn, decide_bound_in_txn; crates/database/db/src/access/nac.rs check_node_access_as, check_node_access_in_txn, check_node_permissions_in_txn; crates/database/db/src/write/autocommit/batch.rs check_attempt_node_access; crates/database/db/src/txn/registry/indexes.rs check_access_in, add_encrypted_index_in_txn_for, delete_encrypted_index_in_txn_for, encrypted_indexes_in_txn_for, all_encrypted_indexes_in_txn_for; crates/database/db/src/collection/encrypted_index.rs DB::add_encrypted_index_as, DB::delete_encrypted_index_as, DB::encrypted_indexes_as, DB::all_encrypted_indexes_as; crates/engine/query/src/runner/turn.rs lent, lent_node_permission; crates/entry-points/defra-node/src/ops/request.rs admitted_caller, txn_owner; crates/surfaces/http/src/auth_middleware.rs auth_middleware; crates/surfaces/http/src/route_permissions.rs reads_collection_first, route_permission; crates/surfaces/http/src/nac_guard.rs require_permissions; crates/surfaces/http/src/nac_adapter.rs NacAdapter::check_permissions, check_permission_message; crates/database/db/src/nac/mod.rs NacManager::check_permissions; crates/database/db/src/nac/edge.rs refresh_edge, refresh_edge_on_commit, refresh_guard, RefreshGuard, reload_after_commit, EdgeGrants::publish, EdgeSnapshot::check, check_all, decide; crates/engine/acp/src/nac/node_acp/snapshot.rs copy_into; crates/database/db/src/nac/write.rs in_write; crates/database/db/src/nac/mod.rs initialize, enable, purge; crates/entry-points/defra-node/src/node_builder.rs NodeBuilder::build",
        model_ref: "MC_NacOrder_{Green,Red_SkipGet,Red_OwnFirst,Red_AnonAsNode,Red_OutsideTxn,Red_EdgeOwnOnly,Red_StaleEdge,Red_NoWithdraw}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/cli/src/nac_adapter_tests.rs a_returned_revocation_refuses_the_next_edge_check, the_snapshot_decides_every_permission_as_the_engine_does; crates/database/db/tests/nac/dropped_write.rs a_revoke_dropped_after_its_commit_still_checks_the_edge; crates/database/db/tests/nac/transaction_scope.rs one_decision_names_the_first_permission_missing",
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
        bound_by: "crates/engine/acp/tests/node_access_writes.rs only_node_policy_writes_owe_the_edge_refresh; crates/entry-points/defra-node/tests/unit/document_projector.rs raw_document_mutations_stage_sources_in_the_same_transaction",
    },
    Property {
        family: "Node access control operations",
        name: "goOrder_collection_write / goOrder_alone / firstMissing_none_iff / firstMissing_some / allowed_needs_both / refused_get_collection_first / no_bypass_when_off / no_bypass_anonymous / no_bypass_when_denied / bypass_iff_held",
        axis: Lean,
        anchor: "crates/engine/acp/src/nac/permission.rs NodePermission::go_order; crates/engine/acp/src/nac/node_acp/operations.rs NodeACP::check_in_order; crates/building-blocks/zanzibar/src/engine/mod.rs PermissionEngine::check_in_order; crates/database/db/src/access/nac.rs check_node_access_as, check_node_access_in_txn, check_node_permissions_in_txn; crates/engine/query/src/runner/turn.rs lent, lent_node_permission; crates/database/db/src/read/lensed/fetcher/mod.rs dac_bypass; crates/foundation/defra-core/src/request_context.rs RequestContext::with_dac_bypass_denied; crates/surfaces/p2p-adapter/src/pinc.rs PincP2PAdapter::check_nac",
        model_ref: "NacOrder (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A collection is its own NAC object, keyed by its stable collection
        // ID, whose parent is implicitly the node: one decision is the node
        // arm first and then the collection's own relations, and the
        // relations nest (`manager ⊇ writer ⊇ reader`). The creator's
        // owner tuple is written in the collection's transaction and the
        // collection's relations are removed in the delete's; the node's
        // identity and an anonymous caller get none. A committed yes obeyed
        // the tiers that allow it, a caller the tiers allow is never
        // refused, a manager neither deletes the collection nor grants
        // `manager` (the owner and the node owner do), and a committed
        // decision read the tuples in its own transaction, so a revoke that
        // lands first aborts it.
        family: "Node access control operations",
        name: "INV_OwnerMatchesCreator / INV_NoStaleYes / INV_CommittedIsBounded / INV_NoWrongRefusal / INV_DeleteIsOwnersOnly / INV_GrantsStayInTier",
        axis: Tla,
        anchor: "crates/engine/acp/src/nac/policy.rs create_node_policy; crates/engine/acp/src/nac/permission.rs NodePermission; crates/database/db/src/collection/ops/add/mod.rs add_collection; crates/database/db/src/collection/ops/create.rs create_collections_atomic; crates/database/db/src/collection/ops/delete.rs delete_collection_as, delete_collections_as; crates/surfaces/http/src/handlers/collections.rs delete_collections_by_names; crates/entry-points/cli/src/commands/client/collection/document.rs CollectionDeleteArgs::execute; crates/database/db/src/access/nac.rs check_node_access_as, check_node_access_in_txn; crates/database/db/src/definition/patch/mod.rs patch_collection_with_txn; crates/database/db/src/nac/write.rs NacManager::decide_relationship; crates/database/db/src/access/nac_ops/mod.rs add_nac_actor_relationship_as, delete_nac_actor_relationship_as; crates/engine/query/src/runner/turn.rs lent; crates/building-blocks/zanzibar/src/engine/evaluate.rs PermissionEngine::evaluate_expr_inner",
        model_ref: "MC_CollectionOwnership_{Green,Red_OwnerOutsideTxn,Red_SkipNodeArm,Red_SkipOwnerArm,Red_NoRevalidate,Red_KeepOwnerOnDelete,Red_OverGrant,Red_ManagerDeletes,Red_ManagerGrantsManager}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Node access control operations",
        name: "node_grant_works / nothing_without_grant_or_relation / owner_holds_every / stronger_holds_every_weaker / reader_cannot_update_a_document / reader_cannot_delete_an_encrypted_index / writer_cannot_patch_the_collection / writer_cannot_add_an_encrypted_index / writer_cannot_delete_an_encrypted_index / manager_cannot_delete_the_collection / manager_cannot_grant_a_manager / nobody_grants_the_owner / manager_grants_readers_and_writers / the_call_never_lets_a_manager_grant_a_manager / readers_and_writers_change_no_relation / owner_changes_only_grantable_relations / node_owner_grants_every_relation / order_only_affects_cost / one_parent_tuple_arrow / no_parent_tuple_grants_only_relations",
        axis: Lean,
        anchor: "crates/engine/acp/src/nac/policy.rs create_node_policy; crates/engine/acp/src/nac/permission.rs NodePermission; crates/database/db/src/access/nac.rs check_node_access_as, check_node_access_in_txn; crates/database/db/src/nac/write.rs NacManager::decide_relationship; crates/database/db/src/access/nac_ops/mod.rs add_nac_actor_relationship_as, delete_nac_actor_relationship_as; crates/building-blocks/zanzibar/src/engine/evaluate.rs PermissionEngine::evaluate_expr_inner",
        model_ref: "NacCollectionScope (lake build)",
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
];
