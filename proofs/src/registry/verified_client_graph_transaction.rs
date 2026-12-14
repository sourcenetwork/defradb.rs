use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-node, query, db, acp, vera";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Verified client graph transaction",
        name: "exact operation and graph, active bound authority, revocation and atomic mixed-actor commit",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/node_core/execute.rs NodeCore::execute_verified_graph; crates/database/db/src/block/builder/verified_client_create.rs; crates/database/db/src/block/builder/verified_client_mutation.rs; crates/engine/query/src/runner/turn.rs lent",
        model_ref: "MC_VerifiedClientGraph_{Green,Red_*}.cfg",
        tiers: &[Boundary, Contract],
        bound_by: "crates/entry-points/defra-node/tests/unit/verified_create.rs verified_user_create_shares_node_transaction_with_agent_effects, verified_update_and_delete_use_exact_actor_and_transaction_state, verified_create_allows_disabled_nac_and_unbound_collection",
    },
    Property {
        family: "Verified client graph transaction",
        name: "exact evidence, signed actor, consumed wave and transaction-bound authority",
        axis: Lean,
        anchor: "crates/database/db/src/block/builder/verified_client_create.rs; crates/database/db/src/block/builder/verified_client_mutation.rs; crates/entry-points/defra-node/src/node_core/execute.rs NodeCore::execute_verified_graph",
        model_ref: "VerifiedCreateHandoff and VerifiedMutationHandoff (lake build); client_create_graph::signed_create_evidence_matches_the_modeled_exact_handoff",
        tiers: &[Boundary, Contract],
        bound_by: "crates/database/db/tests/block/client_create_graph.rs signed_create_evidence_matches_the_modeled_exact_handoff, trusted_delete_graph_matches_model_and_refuses_other_waves; crates/entry-points/defra-node/tests/unit/verified_create.rs verified_update_and_delete_use_exact_actor_and_transaction_state",
    },
    Property {
        // The index the parked refusals are filed in, a data structure with
        // its invariants proven over any sequence of operations and its
        // observable results executed against the Rust type.
        family: "Verified client graph transaction",
        name: "inv_run / bounded_after_any_run / no_dangling_after_any_run / present_iff / has_waiters_iff / release_takes / release_leaves_no_trace / release_keeps / release_keeps_waiting / release_hands_back / release_idempotent / wf_run / releaseParked_count / picked_are_documents / release_parked_hands_back_only_parked / release_parked_keeps_governance / release_parked_drains / release_parked_twice_finds_nothing / defer_when_full_changes_nothing / defer_full_key_unchanged / defer_keeps_others / defer_keeps_other_waiters / park_of_room / park_of_full / park_files_under_both / park_past_document_bound / parked_released_by_either: the deferred-composite index keeps its per-key and per-node bounds and has no dangling entry after any operations, filing never drops another composite, a parked composite is filed under its document and the refused composite and leaves both when either releases it, a parked composite its document has no room for is not indexed at all, a release is idempotent, and the sweep hands back only composites parked under a document",
        axis: Lean,
        anchor: "crates/database/db/src/merge/governance/deferred.rs DeferredMerges::defer, DeferredMerges::park, DeferredMerges::release, DeferredMerges::release_parked, DeferredMerges::enqueue_ready, DeferredMerges::take_ready, DeferredMerges::forget, DeferredMerges::take_entry, DeferredMerges::unindex, MAX_DEFERRED_COMPOSITES, MAX_WAITERS_PER_DEPENDENCY, MAX_AWAITED_PER_COMPOSITE; crates/database/db/src/merge/governance/awaited.rs WaitKey::AcpObject, Deferral; crates/database/db/src/merge/merge_handler/composite.rs prepare_composite_merge",
        model_ref: "DeferredMerges (lake build; lake env lean --run DeferredMerges/Conformance.lean)",
        tiers: &[Boundary, Contract],
        bound_by: "crates/database/db/src/merge/governance/deferred_conformance_tests.rs the_index_matches_the_executed_model; crates/database/db/src/merge/governance/deferred.rs the_sweep_releases_parked_composites_only, a_change_parked_past_its_documents_bound_is_not_indexed",
    },
];
