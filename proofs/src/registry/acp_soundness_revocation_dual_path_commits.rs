use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "acp, zanzibar, vera, query, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "AuthorityOnly and DisclosureOnly scope negative access observations",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/owners.rs observe_access",
        model_ref: "MC_AuthoritativeAbsence_Green.cfg / MC_AuthoritativeAbsence_Red_*.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/acp/dac/authoritative_absence.rs local_write_authority_discloses_absence_only_to_entitled_actors, peer_document_is_unknown_until_replication_makes_it_visible",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "AuthoritativeAbsence.hidden, replica_missing, authority_distinguishes and public_live_row_visible",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/owners.rs observe_access",
        model_ref: "AuthoritativeAbsence",
        tiers: &[Contract],
        bound_by: "crates/entry-points/defra-node/src/owner_observation_tests.rs modeled_authoritative_absence via unified_access_matches_lean_and_validates_authority_at_commit; tools/integration-test/tests/testo/acp/dac/authoritative_absence.rs peer_document_is_unknown_until_replication_makes_it_visible",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "Unified access observations preserve mode-specific gates and transactional authority",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/owners.rs; crates/database/db/src/read/lensed/fetcher/mod.rs",
        model_ref: "MC_UnifiedAccess_Green.cfg / MC_UnifiedAccess_Red_*.cfg",
        tiers: &[Contract],
        bound_by: "crates/engine/query/src/runner/owners_tests.rs unified_access_rejects_or_reports_unavailable_without_bound_acp, delegated_turn_uses_certified_acp_even_if_fetcher_fallback_is_unbound",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "Acp.OwnerObservation.accessDecision preserves delegated and named gates and masks hidden denials",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/owners.rs",
        model_ref: "Acp.OwnerObservation",
        tiers: &[Contract],
        bound_by: "crates/entry-points/defra-node/src/owner_observation_tests.rs unified_access_matches_lean_and_validates_authority_at_commit; crates/engine/query/src/runner/owners_tests.rs unified_access_rejects_or_reports_unavailable_without_bound_acp; crates/database/db/tests/read/owner_observation.rs owner_observation_rejects_a_claim_without_a_bound_transaction_view",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "Owner and visibility observations retain read gates and the transaction snapshot",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/owners.rs; crates/database/db/src/read/lensed/fetcher/mod.rs",
        model_ref: "MC_OwnerObservation_Green.cfg / MC_OwnerObservation_Red_*.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/read/owner_observation.rs owner_observation_rejects_a_claim_without_a_bound_transaction_view; crates/engine/query/src/runner/owners_tests.rs owner_observation_rejects_a_fetcher_without_a_transaction_view",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_NeverRevealed / INV_StrictComplete / INV_DenialNeverErrors / INV_LateWaited / INV_NamesNothing / INV_TxnUsable / INV_FailedReturnsNothing / INV_DefaultNeverFails: no read returns a row its caller may not read; a strict read answers with every row the caller may read or fails, returning no row, only on a check that had no answer after the provider's waits, never on a denial, naming no document and leaving its transaction usable; a default read never fails on a check and may answer partially (DefaultPartialWitness)",
        axis: Tla,
        anchor: "crates/engine/query/src/plan/permission_filter.rs AcpReadCheck; crates/engine/query/src/runner/strict_access.rs access_check_failure; crates/foundation/defra-core/src/request_context.rs strict_access_reads; crates/engine/query/src/error.rs AccessCheckUnavailable, from_acp; crates/engine/vera/src/vera_rs/provider/verified.rs late; crates/engine/vera/src/vera_rs/provider/reach.rs read_error",
        model_ref: "MC_StrictAccessRead_{Green,Red_Partial,Red_DenialErrors,Red_NoWait,Red_Reveal,Red_NamesRow,Red_TxnBroken,Red_PublishEarly,Red_DefaultPartialWitness}.cfg",
        tiers: &[Boundary, Contract],
        bound_by: "crates/engine/query/src/plan/permission_filter.rs a_strict_read_fails_on_an_unanswered_check_and_only_filters_a_denial, permission_errors_fail_closed_without_stopping_the_scan; crates/entry-points/defra-node/tests/unit/strict_access_reads.rs a_row_whose_check_cannot_be_answered_is_dropped_without_an_error, a_strict_read_fails_where_the_default_drops_and_only_filters_a_denial, a_failed_strict_read_in_a_transaction_leaves_it_usable, a_strict_request_whose_prepared_access_input_cannot_be_answered_fails_classified, a_strict_top_level_aggregate_fails_classified; crates/entry-points/defra-node/tests/embedded_vera/strict_reads.rs a_strict_read_fails_while_the_deployment_cannot_be_reached; crates/engine/vera/src/vera_rs/provider/verified/tests.rs a_late_read_is_told_from_a_wrong_one",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "StrictAccessRule.denial_drops, allow_keeps, default_never_fails, strict_never_drops_unanswered, strict_fails_only_unanswered, retryable_iff_late and kept_only_allowed",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/permission_filter.rs AcpReadCheck",
        model_ref: "StrictAccessRule",
        tiers: &[Contract],
        bound_by: "crates/engine/query/src/plan/permission_filter.rs a_strict_read_fails_on_an_unanswered_check_and_only_filters_a_denial",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "Acp.OwnerObservation.exact_snapshot, unreadable_observation_hidden and unregistered_read_keeps_visibility",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/owners.rs",
        model_ref: "Acp.OwnerObservation",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/read/owner_observation.rs owner_observation_rejects_a_claim_without_a_bound_transaction_view; crates/engine/query/src/runner/owners_tests.rs owner_observation_rejects_a_fetcher_without_a_transaction_view",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_RevocationConsistent + both User and _commits paths gated",
        axis: Tla,
        anchor: "crates/engine/acp; crates/building-blocks/zanzibar/src/expression/mod.rs RelationExpression::FixedTargetUserset, RelationExpression::fixed_target_userset; crates/building-blocks/zanzibar/src/engine/evaluate.rs PermissionEngine::evaluate_expr_inner; crates/engine/query dag-scan",
        model_ref: "MC_Acp_{Green,StaleStore_Red}.cfg / MC_Commits_{Green,Red_ReplicationUngated,Red_UserOnly}.cfg",
        tiers: &[Behavioral, Contract],
        bound_by: "proofs/tests/behavioral/acp.rs acp_dual_path_gating_and_revocation; proofs/tests/lean_conformance.rs lean_relation_expression_vocab_matches_rust",
    },
    Property {
        // Registrations of one document that race each write their own owner
        // key, so only the commit can refuse all but one. The deciding prefix
        // scan is a validated scan: a registration that commits under the
        // prefix after another's snapshot makes the other conflict, and it
        // returns false. The sentinel byte it replaces never conflicted on
        // regolith, which commits a write that leaves a key as it was.
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_OneOwner / INV_WinnersOwn / INV_SomeoneWins: racing registrations of one document leave exactly one owner",
        axis: Tla,
        anchor: "crates/engine/acp/src/persistent.rs PersistentAcpStore::register_doc_atomic, delete_doc_tuples; crates/engine/acp/src/store.rs AcpStore::register_doc_atomic",
        model_ref: "MC_RegisterDocOnce_{Green,Red_NoValidation,Red_Sentinel}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A delete keeps the document's ACP object, so the history the node
        // retains reads under the same decision as before; a purge removes
        // the object with the history, and a deleted DocID cannot be added
        // again until then. Truncate is outside this model: it keeps the
        // object and grants for Go parity and is covered by
        // go.collection.truncate.acp.
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_NoUnintendedRead: nobody reads a document's history whom its current owner has not let read it, across delete, revocation, purge and re-creation",
        axis: Tla,
        anchor: "crates/database/db/src/write/autocommit/helpers.rs archive_deleted_doc, register_created_doc; crates/database/db/src/write/autocommit/mod.rs register_deleted_doc_with_acp_as; crates/engine/query/src/runner/mutation.rs execute_single_mutation; crates/database/db/src/merge/merge_handler/composite_persist.rs handle_deletion; crates/database/db/src/collection/acp.rs release_purged_doc_objects; crates/engine/acp/src/read_access.rs DirectChecker",
        model_ref: "MC_DeletedHistory_{Green,Red_UnregisterOnDelete,Red_KeepOnPurge,Red_NoFence}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/acp/dac/deleted_history.rs a_deleted_documents_history_stays_hidden_from_an_actor_without_access, a_delete_committed_in_a_transaction_keeps_the_history_hidden, a_reader_keeps_a_deleted_documents_history_until_revoked, a_purged_document_added_again_takes_no_earlier_grant, a_deleted_documents_history_stays_hidden_after_peer_replication",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "DeletedHistory.delete_keeps_access / deleted_history_hidden_from_foreign / owner_reads_deleted_history / reader_keeps_grant_after_delete / revoke_after_delete_denies_reader / unregister_on_delete_leaks / recreate_refused_while_deleted / purged_then_recreated_has_no_reader / purged_document_recreated_by_another_denies_previous_owner / kept_object_carries_the_grant",
        axis: Lean,
        anchor: "crates/database/db/src/write/autocommit/helpers.rs archive_deleted_doc, register_created_doc; crates/database/db/src/collection/acp.rs release_purged_doc_objects; crates/engine/acp/src/read_access.rs DirectChecker",
        model_ref: "DeletedHistory (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/acp/dac/deleted_history.rs a_deleted_documents_history_stays_hidden_from_an_actor_without_access, a_reader_keeps_a_deleted_documents_history_until_revoked, a_purged_document_added_again_takes_no_earlier_grant",
    },
];
