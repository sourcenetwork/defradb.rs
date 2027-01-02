use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, acp, query, vera, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Adding a branchable collection under a policy in the default mode
        // or as a join of an object another identity owns: the request is
        // prepared, the provider observed, the collections staged, a remote
        // answer confirmed, the transaction committed and the collections
        // published, while objects are archived, retired, given away or
        // certified, the policy is routed to another home, node access is
        // revoked, the request is retried and its statement rolled back.
        // The contract of `defra.acp.branchable.join_existing`.
        family: "Branchable collection join",
        name: "INV_NoForeignAdoption / INV_JoinNeverRegisters / INV_EvidenceMatchesTarget / INV_KeptTargetsVerified / INV_AtomicBatch / INV_LocalDecisionValidated / INV_RemoteObservationConfirmed / INV_RollbackRestoresState / INV_NoPrematurePublication / INV_AccessFollowsLiveAcp: the default mode never adopts another owner's collection object, a join registers nothing, every collection is decided on an answer read for it, a kept collection is checked, a request adds all of its collections or none, a Local ACP commit stands only on decisions that still hold, a remote answer is confirmed at commit, a rollback leaves nothing, nothing is published before it is durable, and a later read is allowed only while the provider allows its actor: not after an archive, not by the previous owner after a transfer, which keeps every other relationship, and not by a reader whose grant was revoked",
        axis: Tla,
        anchor: "crates/engine/acp/src/collection_registration.rs decide_register, decide_join, RegistrationObservation; crates/engine/acp/src/dac.rs DocumentRegistration, DocumentACP::observe_registration, DocumentACP::bind_transaction, DocumentACP::is_foreign_policy; crates/database/db/src/collection/acp.rs collection_to_register_acp; crates/database/db/src/collection/ops/add/join.rs Join::targets, Join::verify_in, JoinEvidence::observe, JoinEvidence::take_confirmation, JoinRounds; crates/database/db/src/txn/mod.rs OwedAcpRegistration; crates/database/db/src/txn/registry/owned.rs OwnedTxn::commit, OwnedTxn::commit_confirmed; crates/engine/query/src/runner/owner_confirmation.rs QueryRunner::commit_confirming; crates/database/db/src/collection/ops/add/existing.rs Sorted; crates/database/db/src/collection/ops/add/if_missing.rs add_collections_prepared; crates/database/db/src/txn/registry/schemas.rs add_collection_statement; crates/engine/query/src/txn/collection_evidence.rs CollectionEvidenceKey, observe_collection_registration; crates/engine/query/src/txn/observed_owners.rs ObservedOwners::confirm",
        model_ref: "MC_BranchableCollectionJoin_{Green_Local,Green_Local_AllNew,Green_Remote,Green_Remote_AllNew,Red_ForeignAdoption,Red_JoinRegisters,Red_WeakEvidenceCache,Red_SkipKeptTarget,Red_PartialBatch,Red_UnvalidatedLocalRead,Red_SkipRemoteConfirm,Red_LeakyRollback,Red_PrematurePublish,Red_StaleAccess}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/collection/join.rs the_default_mode_still_refuses_another_owners_collection, a_join_under_the_expected_owner_adds_the_collection_and_writes_nothing, a_kept_collection_is_verified_against_the_owner_too, a_join_of_several_collections_is_all_or_nothing; crates/database/db/tests/collection/join/transaction.rs an_archive_that_commits_first_fails_the_joining_transaction, a_join_in_a_transaction_is_verified_in_its_statement_and_rolls_back_cleanly; crates/database/db/tests/collection/join/remote.rs a_remote_answer_is_read_at_the_edge_and_once_more_before_the_commit, an_answer_that_changes_before_the_commit_is_decided_again, an_answer_of_another_home_is_never_used, an_explicit_transaction_confirms_a_remote_answer_at_commit, a_refused_statement_leaves_no_answer_for_the_commit; crates/database/db/tests/collection/join/commit_gate.rs a_commit_that_confirms_nothing_refuses_a_transaction_told_a_remote_answer, the_runners_commit_reads_a_remote_answer_again_and_commits_on_the_same_one, the_runners_commit_fails_on_an_answer_that_changed_or_was_not_given; crates/database/db/tests/collection/join/retries.rs a_remote_join_needs_no_retry_budget_on_a_stable_provider, an_answer_that_changes_is_a_retry_and_is_refused_without_a_budget, a_lost_commit_has_the_answer_read_again_and_a_transfer_since_refuses_the_join, a_lost_commit_is_confirmed_again_and_joins_on_the_same_answer; crates/database/db/tests/collection/join/view.rs a_view_is_never_made_under_a_join_and_is_registered_without_one; crates/engine/vera/src/foreign_observation_tests.rs an_observation_names_the_home_whose_provider_answered; crates/entry-points/defra-node/tests/anonymous_join.rs an_anonymous_join_is_refused_on_a_node_that_acts_as_its_identity; crates/entry-points/defra-node/tests/embedded_vera_replication/join.rs a_joiner_reads_and_writes_only_what_the_owner_shares_document_by_document, a_join_in_a_transaction_is_confirmed_at_its_commit",
    },
    Property {
        // The decision for one collection object by mode, and for a whole
        // request: the default mode accepts an existing object only under
        // the caller, a join accepts exactly a live object under the
        // expected owner, answered by the home the policy is decided at
        // now, and never registers, nothing is registered under
        // another deployment's policy, an answer read for another request
        // authorizes nothing, a request is all or nothing with its kept
        // collections checked, and a join leaves every access decision as
        // it was.
        family: "Branchable collection join",
        name: "BranchableCollectionRegistration.register_never_adopts_foreign_owner / join_succeeds_iff_eligible_live_and_owner_matched / join_never_registers / foreign_policy_never_registers / non_live_states_refused_by_join / join_answer_of_another_home_is_refused / join_failure_is_uniform / evidence_mismatch_rejected / evidence_for_another_request_is_refused / batch_all_or_nothing_including_kept / kept_target_with_wrong_owner_fails_the_join / mixed_sdl_fails_the_join / join_preserves_access_decisions",
        axis: Lean,
        anchor: "crates/engine/acp/src/collection_registration.rs decide_register, decide_join, RegistrationObservation; crates/engine/acp/src/dac.rs DocumentRegistration, DocumentACP::observe_registration, DocumentACP::is_foreign_policy, DocumentACP::canonical_actor; crates/database/db/src/collection/acp.rs collection_to_register_acp; crates/database/db/src/collection/ops/add/join.rs Join::targets, Join::verify_in, Join::decide; crates/engine/query/src/txn/collection_evidence.rs CollectionEvidenceKey; crates/database/db/src/collection/ops/add/existing.rs Sorted",
        model_ref: "BranchableCollectionRegistration.lean",
        tiers: &[Contract],
        bound_by: "crates/engine/acp/src/collection_registration.rs register_never_adopts_foreign_owner, foreign_policy_never_registers, register_registers_what_nobody_holds, join_succeeds_iff_live_and_owner_matched; crates/engine/query/src/txn/collection_evidence.rs a_request_differs_when_any_field_of_its_key_does, a_request_of_another_operation_is_not_observed; crates/database/db/tests/collection/join.rs the_default_mode_still_refuses_another_owners_collection, a_join_under_the_expected_owner_adds_the_collection_and_writes_nothing, a_join_under_another_owner_fails_and_adds_nothing, a_join_of_an_unregistered_object_fails_the_same_and_registers_nothing, a_join_of_several_collections_is_all_or_nothing, a_kept_collection_is_verified_against_the_owner_too; crates/database/db/tests/collection/join/admission.rs every_declared_collection_must_be_branchable_under_a_policy; crates/database/db/tests/collection/join/remote.rs each_state_that_is_not_live_under_the_owner_keeps_its_own_refusal, an_answer_of_another_home_is_never_used; crates/engine/vera/src/dac/tests/observation.rs an_absent_object_is_observed_public_or_closed_and_never_awaited",
    },
];
