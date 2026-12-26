use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p, db, defra-core, defra-p2p-adapter";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Local-only collections",
        name: "INV_Private / INV_LinkComplete / INV_Adopted / INV_DenyResidue / INV_SharedKeepsHistory / INV_CollectionAttribution / INV_DeleteEmpty / INV_LiveHeads",
        axis: Tla,
        anchor: "crates/database/db/src/block/cleanup.rs delete_unowned_dag, drop_dag_signature_owners, deny_dag; crates/database/db/src/block/attribution.rs deny, is_denied, record_collection_signature; crates/database/db/src/collection/ops/delete.rs DeleteCollection::delete_one_collection; crates/database/db/src/collection/ops/version.rs DeleteVersions::delete_selected_versions; crates/database/db/src/collection/ops/local_history.rs clear_local_history; crates/database/db/src/merge/merge_handler/collection.rs record_collection_signature_ownership; crates/surfaces/p2p-adapter/src/read_gate.rs DbBlockClassifier::classify, classify_indexed, indexed_meta_in, unknown_class",
        model_ref: "MC_LocalBlockLifecycle_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/local_blocks/lifecycle.rs filtered_truncate_keeps_local_auxiliary_blocks_private, branchable_purge_keeps_local_auxiliary_blocks_private, local_delete_refuses_documents_and_recreation_has_no_dead_heads, local_batch_delete_removes_history_and_recreation_has_no_dead_heads, merged_collection_signatures_remain_readable_without_a_document_id, a_truncated_signature_marker_never_grants_replayed_bytes, foreign_owner_rows_cannot_change_a_collection_signatures_policy_scope",
    },
    Property {
        family: "Local-only collections",
        name: "owner_retains / parent_retains / marker_denies / unresolved_scope_denied / attribution_grants_nothing / marker_has_no_payload / foreign_scope_denied / matching_scope_kept / cleanup_remembers_local / shared_cleanup_preserves",
        axis: Lean,
        anchor: "crates/database/db/src/block/cleanup.rs delete_unowned_dag, drop_dag_signature_owners, deny_dag; crates/database/db/src/block/attribution.rs deny, is_denied; crates/surfaces/p2p-adapter/src/read_gate.rs DbBlockClassifier::classify, classify_indexed, indexed_meta_in, unknown_class",
        model_ref: "LocalBlockLifecycle.lean",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/local_blocks/lifecycle.rs filtered_truncate_keeps_local_auxiliary_blocks_private, branchable_purge_keeps_local_auxiliary_blocks_private, local_delete_refuses_documents_and_recreation_has_no_dead_heads, a_truncated_signature_marker_never_grants_replayed_bytes, foreign_owner_rows_cannot_change_a_collection_signatures_policy_scope",
    },
    Property {
        family: "Local-only collections",
        name: "INV_LocalAuxiliaryNeverServed / INV_UnlinkedRootKept / INV_LocalNeverImported: auxiliary ownership protects local blocks without letting unrelated CAR members cancel shared recovery",
        axis: Tla,
        anchor: "crates/database/db/src/write/autocommit/helpers.rs register_block_doc_id_mappings, write_branchable_collection_block; crates/surfaces/p2p-adapter/src/read_gate.rs DbBlockClassifier::classify; crates/database/p2p/src/sync/coordinator/receive_gate.rs SyncCoordinator::gate_fetched, car_root_reaches_local; crates/database/p2p/src/sync/coordinator/event_handler/car.rs SyncCoordinator::handle_car_fetch_response",
        model_ref: "MC_LocalOnlyBlockAdmission_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/tests/unit/read_gate_auxiliary.rs locally_written_signatures_keep_the_local_collection_private, local_signed_encrypted_branchable_writes_classify_every_auxiliary_block, shared_signed_encrypted_branchable_writes_retain_document_attribution; crates/database/p2p/tests/unit/local_car_admission.rs an_unlinked_local_block_does_not_discharge_a_shared_root, a_partial_shared_car_drops_its_unlinked_local_block, a_root_linked_to_a_local_block_is_refused_before_import, a_stored_root_linked_to_a_local_block_is_refused_before_import",
    },
    Property {
        family: "Local-only collections",
        name: "owned_local_is_classified / unrelated_local_member_changes_nothing / shared_has_no_local / shared_member_is_retained: ownership identifies local auxiliary blocks and CAR filtering preserves shared members",
        axis: Lean,
        anchor: "crates/database/db/src/write/autocommit/helpers.rs register_block_doc_id_mappings; crates/surfaces/p2p-adapter/src/read_gate.rs DbBlockClassifier::classify; crates/database/p2p/src/sync/coordinator/receive_gate.rs SyncCoordinator::gate_fetched, car_root_reaches_local",
        model_ref: "LocalOnlyBlockAdmission.lean",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/tests/unit/read_gate_auxiliary.rs locally_written_signatures_keep_the_local_collection_private, shared_signed_encrypted_branchable_writes_retain_document_attribution; crates/database/p2p/tests/unit/local_car_admission.rs a_shared_car_imports_its_field, an_unlinked_local_block_does_not_discharge_a_shared_root",
    },
    Property {
        // Local-only collections are checked at every outbound lane and before
        // every inbound store. Explicit replicator selection fails; an empty
        // selection, meaning all collections, skips local-only collections.
        family: "Local-only collections",
        name: "INV_LocalNeverSent / INV_LocalNeverStored / INV_ExplicitLocalRejected / INV_AllSkipsLocal",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/broadcast.rs SyncCoordinator::broadcast_local_update_with_creator; crates/database/p2p/src/sync/coordinator/receive_gate.rs SyncCoordinator::gate_arrival and gate_fetched; crates/database/p2p/src/sync/coordinator/event_handler/doc_sync.rs SyncCoordinator::handle_doc_sync_request; crates/database/p2p/src/sync/coordinator/event_handler/branchable_sync.rs SyncCoordinator::handle_branchable_sync_request; crates/database/p2p/src/sync/coordinator/event_handler/car.rs SyncCoordinator::filter_car_response_blocks; crates/database/p2p/src/sync/coordinator/event_handler/block_sync.rs SyncCoordinator::handle_block_sync_block_received; crates/surfaces/p2p-adapter/src/lib.rs reject_explicit_local_collections; crates/surfaces/p2p-adapter/src/pinc.rs PincP2PAdapter::sync_documents, PincP2PAdapter::sync_branchable_collection; crates/database/db/src/merge/push_docs.rs selected; crates/surfaces/p2p-adapter/src/read_gate.rs DbBlockClassifier::classify; crates/surfaces/p2p-adapter/src/transport_doc_pusher.rs DbTransportDocPusher::list_collections and validate_branchable_collection; crates/database/db/src/chunk/follow.rs current_chunk_ids; crates/database/db/src/collection/ops/lookup.rs DB::is_local_collection, DB::is_local_root; crates/surfaces/p2p-adapter/src/collection_policy.rs DbCollectionReplicationPolicy::is_local_collection",
        model_ref: "MC_LocalOnlyCollections_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/merge/receive_gate.rs the_gate_refuses_local_only_collections_without_a_filter, the_gate_refuses_a_local_head_even_with_an_unknown_collection_id; crates/database/db/tests/chunk/follow.rs a_local_only_parent_follows_nothing; crates/database/db/tests/merge/collection_heads.rs a_deactivated_local_only_collection_exposes_no_heads; tools/integration-test/tests/testo/collection_version/local_blocks/serving.rs a_deactivated_local_collection_answers_a_peer_with_no_heads; crates/database/db/tests/merge/head_provider.rs an_uncached_local_only_collection_exposes_no_document_heads",
    },
    Property {
        // The wire flag is omitted for replicable collections and present as
        // true for local-only collections, with decoding preserving the bit.
        family: "Local-only collections",
        name: "local_roundtrip / replicable_omits_field / local_writes_true / local_changes_wire",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/block_delta.rs CollectionDefinitionDeltaPayload::with_local; crates/foundation/defra-core/src/ipld/to_ipld.rs TryFrom<&CollectionDefinitionDeltaPayload> for Ipld; crates/foundation/defra-core/src/ipld/from_ipld.rs parse_flag",
        model_ref: "LocalOnlyCollections.lean",
        tiers: &[Boundary],
        bound_by: "",
    },
];
