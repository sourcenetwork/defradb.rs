use super::{Axis::*, Property, Tier::*};

/// The durable grant, merge attempt, and startup restoration share this contract.
pub(super) const CRATES: &str = "p2p, db, storage, defra-p2p-adapter";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Pending replicator revocation",
        name: "INV_NoRevokedBypass / INV_RetainedGrant / INV_InputBeforeAttempt / INV_FallbackAnswered",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/event_handler/pushlog.rs handle_two_stream_request; crates/database/db/src/merge/merge_handler/replicator_grant.rs check_replicator_grant; crates/database/db/src/merge/merge_handler/grant_input.rs prepare_grant_fallback, answer_grant_input, answer_grant_inputs; crates/surfaces/p2p-adapter/src/pinc_peer/peer.rs PincPeer::assemble",
        model_ref: "MC_PendingReplicatorRevocation_{Green,Red_Stale,Red_Admission,Red_Restore,Red_Input,Red_Link}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/net/replicator_revocation_pending.rs a_pending_protected_root_loses_the_bypass_when_its_peer_is_removed, a_pending_protected_root_keeps_the_bypass_while_its_peer_is_registered; crates/database/db/tests/merge/replicator_grant_contract.rs a_revocation_after_the_grant_read_conflicts_the_mutation; crates/database/db/tests/merge/grant_input_contract.rs a_fallback_miss_ends_the_attempt_without_calling_the_remote_hook; crates/database/db/tests/merge/replica_registration.rs a_batch_asks_for_every_missing_read_answer_in_one_pass",
    },
    Property {
        family: "Pending replicator revocation",
        name: "revoked_uses_acp / registered_keeps_bypass / no_new_bypass / conflict_publishes_nothing / linked_request_reaches_caller",
        axis: Lean,
        anchor: "crates/database/db/src/merge/merge_handler/replicator_grant.rs check_replicator_grant; crates/database/db/src/merge/merge_handler/collection.rs needs_merge_input, process_collection_delta_merge",
        model_ref: "PendingReplicatorRevocation (lake build)",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/tests/merge/replicator_grant_contract.rs a_revocation_after_the_grant_read_conflicts_the_mutation; tools/integration-test/tests/testo/net/replicator_revocation_pending.rs a_pending_protected_root_loses_the_bypass_when_its_peer_is_removed, a_pending_protected_root_keeps_the_bypass_while_its_peer_is_registered",
    },
];
