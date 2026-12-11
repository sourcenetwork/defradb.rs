use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p, defra-core";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Replicator collection scope",
        name: "INV_MatchingScope / INV_AbsentScopeDenies / INV_StableIdentity / INV_AuthorizationUnchanged: the ordinary exception applies only to a matching stable collection",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/event_handler/branchable_sync.rs handle_branchable_sync_reply; crates/database/p2p/src/sync/coordinator/event_handler/pushlog.rs handle_two_stream_request; crates/database/p2p/src/sync/coordinator/dag_context.rs fill_missing_from_block; crates/foundation/defra-core/src/merge.rs allows_explicit_replay_for",
        model_ref: "MC_ReplicatorCollectionScope_{Green,Red_CrossCollection,Red_AcceptAbsent,Red_OverwriteKnown,Red_IgnoreAuthorization,Red_IgnoreRegistration}.cfg",
        // Testo covers protected delivery within the same scope after a patch.
        // The predicate test guards the decision; the p2p tests guard metadata.
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/net/simple/replicator/collection_scope.rs a_registered_sender_delivers_a_protected_document_after_a_schema_patch; crates/database/p2p/src/sync/coordinator/access_tests.rs branchable_sync_blank_reply_remerges_without_a_grant, two_stream_registration_applies_only_to_the_registered_collection; crates/database/p2p/src/sync/coordinator/dag_context.rs a_blank_collection_is_filled_from_the_block, a_known_collection_survives_a_blocks_version_id; crates/foundation/defra-core/src/merge.rs a_grant_does_not_cross_collections, explicit_replay_authorizer_prefers_verified_creator, explicit_replay_authorizer_rejects_creator_mismatch",
    },
    Property {
        family: "Replicator collection scope",
        name: "ReplicatorCollectionScope.known_scope_survives_version / unknown_scope_uses_block / ordinary_grant_iff_match / absent_scope_denies / authorization_result_unchanged",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/coordinator/dag_context.rs fill_missing_from_block; crates/foundation/defra-core/src/merge.rs allows_explicit_replay_for, explicit_replay_authorizer_for",
        model_ref: "ReplicatorCollectionScope.lean",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/dag_context.rs a_blank_collection_is_filled_from_the_block, a_known_collection_survives_a_blocks_version_id; crates/foundation/defra-core/src/merge.rs a_grant_does_not_cross_collections, explicit_replay_authorizer_falls_back_to_self_reported_creator, explicit_replay_authorizer_prefers_verified_creator, explicit_replay_authorizer_rejects_creator_mismatch",
    },
];
