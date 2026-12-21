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
        name: "INV_NoStale / INV_SameHash / INV_AcceptValid: certified assignments honor the caller's position floor",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/provider/assignments.rs check_position",
        model_ref: "MC_AssignmentPosition_{Green,Red_Stale,Red_Hash}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera/src/vera_rs/provider/assignments.rs position_floor_rejects_replays_and_accepts_a_verified_new_term",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "AssignmentPosition.accepted_iff / stale_term_rejected / stale_height_rejected / same_height_hash_rejected / later_term_accepted / later_height_accepted",
        axis: Lean,
        anchor: "crates/engine/vera/src/vera_rs/provider/assignments.rs check_position",
        model_ref: "AssignmentPosition (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera/src/vera_rs/provider/assignments.rs position_floor_rejects_replays_and_accepts_a_verified_new_term",
    },
    Property {
        // When a takeover's cut may lie below the journal's floor, the journal
        // cannot vouch for what was voided. The provider closes it as
        // recoverable and rebuilds from the node's own ledger of confirmed
        // registrations and relationships, in bounded pages. A page is handed
        // to the outbox before its cursor is written, the pass is complete
        // only at the ledger's end, a cursor of an older term is not resumed,
        // and the provider admits nothing until the source says the pass for
        // the certified term is over, nor after a second outbox asked.
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_NothingLost / INV_TheirsNotLost / INV_RevocationDenies / LIVE_RecoveryEnds: an uncovered takeover recovers without a new worker, page by page through the outbox; no decision is served before everything the deployment lost is owed, nor once a second node's outbox asked, a committed revocation denies throughout, and the pass ends",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/provider/terms.rs Follower::check_with, Follower::recover; crates/engine/vera/src/vera_rs/provider.rs VeraRsProvider::owe_voided_to; crates/engine/vera/src/vera_rs/follow/journal.rs Journal::close_recoverable, Journal::recovery_needed, Journal::recovered; crates/engine/vera/src/vera_rs/follow/mod.rs Follow::admit, reconcile; crates/engine/acp/src/recovery.rs RecoveryLedger::page, RecoveryCursor, RecoverySource; crates/engine/acp/src/external/recovery.rs RecoverySource::next, RecoverySource::delivered; crates/engine/acp/src/external/voided.rs OweAgain::owe_again, OweAgain::settle_owed",
        model_ref: "MC_FollowDeploymentRecovery_{Green,Green_OneRecordPages,Red_NoGate,Red_NoHandOver,Red_CursorFirst,Red_CompleteEveryPage,Red_NeverDone,Red_NoTermFence,Red_NoSharedFence}.cfg",
        tiers: &[Boundary],
        bound_by: "",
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
        name: "INV_NoStaleOwner / INV_NoUnconfirmedAnswer / INV_NothingJoinsCommit / INV_OwedNamesCreator / INV_OwedRecordHeld: an owner lookup inside a transaction on a remote provider names an owed registration's creator from the transaction's view and commits on it only while that record is unchanged; any other owner is the provider's, read at the edge and kept; the commit looks for kept answers in the step that commits, and with answers kept no request joins it and every kept answer is confirmed again at a revision no older than the commit's start, an unreachable provider refusing the commit; a change finalized between that confirmation and the local commit is not caught (WindowWitness)",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/owners.rs remote_owner, owner_job; crates/engine/query/src/txn/observed_owners.rs ObservedOwners; crates/engine/query/src/runner/owner_confirmation.rs commit_confirming; crates/database/db/src/txn/registry/owned.rs commit_unless_told, commit_confirmed; crates/database/db/src/txn/owner/mod.rs finish_unless; crates/database/db/src/txn/owner/table.rs runs, send_request; crates/engine/query/src/txn/context.rs AcpRegistrationProjection",
        model_ref: "MC_RemoteOwnerObservation_{Green,Red_NoConfirm,Red_SplitLook,Red_NoSeal,Red_SlipUnconfirmed,Red_StaleAdmission,Red_OwedIgnored,Red_SettleUnchecked,Red_UnreachableCommits,Red_WindowWitness}.cfg",
        tiers: &[Boundary, Contract],
        bound_by: "crates/entry-points/defra-node/tests/unit/remote_owner_observation.rs an_owner_lookup_in_a_transaction_answers_registered_created_and_owed_documents, an_owner_that_changed_before_the_commit_conflicts_and_commits_nothing, an_unreachable_provider_refuses_the_commit_and_keeps_the_transaction, a_settle_of_the_owed_registration_conflicts_a_decision_made_on_its_creator, a_transaction_that_asked_nobody_commits_without_a_round, a_request_made_during_the_confirmation_round_finds_no_transaction, a_commit_dropped_during_the_round_leaves_the_transaction_to_commit_again, a_commit_dropped_during_the_round_leaves_the_transaction_to_discard, a_guard_dropped_during_the_round_discards_its_transaction; crates/database/db/tests/txn/guard.rs cancellation_after_durable_commit_cannot_undo_it_or_discard_another_transaction; crates/database/db/src/txn/owner/table.rs a_request_reaches_only_an_entry_that_takes_requests; crates/entry-points/defra-node/tests/embedded_vera/owner_in_txn.rs an_owner_lookup_in_a_transaction_answers_on_an_embedded_vera_node, the_is_owner_route_answers_in_a_transaction_on_an_embedded_vera_node",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "RemoteOwnerAnswer.owed_names_creator, provider_only_when_not_owed, commit_only_if_confirmed, changed_answer_conflicts, unconfirmed_conflicts and split_answers_conflict",
        axis: Lean,
        anchor: "crates/engine/query/src/txn/observed_owners.rs ObservedOwners; crates/engine/query/src/runner/owners.rs remote_owner",
        model_ref: "RemoteOwnerAnswer",
        tiers: &[Contract],
        bound_by: "crates/engine/query/src/txn/observed_owners.rs nothing_recorded_commits, commit_only_if_every_answer_is_confirmed_as_itself, split_answers_to_one_request_never_commit",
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
        // The light client checks an answer at the newest root it has
        // authenticated, and refuses one that a block finalized during the
        // round trip overtook. The vera provider asks such a read again, at
        // most ATTEMPTS times, and a read the node answered busy (-32002,
        // evidence not ready by its deadline) again after a jittered pause,
        // only while that pause ends within BUSY_PATIENCE of its first ask,
        // the requests' own time included; the two are counted apart. An
        // error reaches a caller only after every overtaken ask, or once no
        // pause fits in the patience, and a stale answer is never accepted.
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_NeverStale / INV_FailsOnlyWhenEveryAskOvertaken / INV_AttemptsBounded / INV_NeverFromStale / INV_StaleFailsOnlyAtPatience / LIVE_Answers: a read at a stale head waits within its patience for the next revision and is never decided there; a proven read the chain overtook or the node answered busy is asked again, bounded by a count and by elapsed time, never accepted stale",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/provider/verified.rs verified, verified_within, Pace, WallPace, JITTER, ATTEMPTS, BUSY_PATIENCE, BUSY_PAUSE, busy, stale; crates/building-blocks/inputs/src/retry.rs Jitter, pause; crates/engine/vera/src/vera_rs/provider.rs create_policy, query_policy, query_object_owner, verify_access, create_access_decision; backbone:acp-light-client HeaderChain::accept_response, HeaderChain::voided",
        model_ref: "MC_VerifiedRead_{Green,Green_Exhausted,Green_Stale,Red_AcceptStale,Red_NoRetry,Red_Uncapped,Red_NoBusyRetry,Red_BusyUncapped,Red_PausesOnly,Red_UndrawnPause,Red_NoStaleWait,Red_DecideStale}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_Minimum / INV_Fresh / INV_Root: the trust-period guard shape admits a period at the floor or above, and reuse requires an unexpired revision of the current root",
        axis: Tla,
        anchor: "crates/engine/vera/src/tuning.rs AcpTuning::validate_trust_period; crates/engine/vera/src/vera_rs/provider.rs connect, decision_state; crates/engine/vera/src/dac.rs check_doc_access",
        model_ref: "MC_VeraTrustPeriod_{Green_Floor,Green_Long,Green_Invalid,Red_NoFloor,Red_NoAge,Red_NoRoot}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera-embedded/tests/stopped_node_decisions.rs a_remembered_decision_is_not_given_past_the_configured_freshness_limit; crates/entry-points/cli/tests/vera_names.rs cli_rejects_a_trust_period_below_the_floor; crates/entry-points/cli/src/commands/start/server_acp.rs the_configured_trust_period_reaches_the_provider_tuning",
    },
    Property {
        family: "ACP soundness + revocation + dual-path commits",
        name: "VerifiedRemoteAuthority.no_reuse_at_expiry / no_reuse_at_changed_root / reuse_inside_period",
        axis: Lean,
        anchor: "crates/engine/vera/src/vera_rs/provider.rs decision_state; crates/engine/vera/src/dac.rs check_doc_access",
        model_ref: "VerifiedRemoteAuthority (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera-embedded/tests/stopped_node_decisions.rs a_remembered_decision_is_not_given_past_the_configured_freshness_limit",
    },
    Property {
        // When a direct proof RPC returns a root that disagrees with an
        // earlier or cached proof, `reconcile_overtaken_root` evicts stale
        // cache entries synchronously before the retry, while guarding
        // fresher head cache against voided earlier terms, lagging heights,
        // and proofs behind an already caught-up header chain.
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_VoidedTermPreservesHeadCache / INV_NewerTermEvictsStaleCache / INV_LaggingProofPreservesCache / INV_CaughtUpHeadPreservesHeadCache / INV_OvertakenEvictsStaleCache: reconciling an overtaken root evicts stale cache on newer terms or strictly newer heights ahead of the header chain without letting voided terms, lagging heights, or behind-head proofs evict valid head cache",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/provider/verified.rs reconcile_overtaken_root, RootCacheSync, ObservedHead; crates/engine/vera/src/vera_rs/provider/exact_relationship.rs at_policy_root_synced; crates/engine/vera/src/vera_rs/provider/assignments.rs group_member",
        model_ref: "MC_ReconcileOvertakenRoot_{Green,Red_VoidedTermEvicts,Red_NewerTermKeepsStale,Red_VoidedHeadKeepsStale,Red_LaggingEvicts,Red_CaughtUpEvictsHead,Red_NoEvict}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera/src/vera_rs/provider/verified/tests.rs reconcile_overtaken_root_uses_head_when_already_caught_up_and_handles_terms; crates/engine/vera/src/vera_rs/provider/exact_relationship.rs stale_cached_policy_root_evicts_and_succeeds_on_next_attempt, lagging_proof_retries_immediately_without_evicting_fresher_cache, light_block_term_decodes_term_and_guards_term_switch_cache_invalidation",
    },
    Property {
        // A document deleted on a node whose provider archives on delete
        // (vera.rs) owes the archive of its object in the delete's
        // transaction. Whoever the policy lets delete may delete; the archive
        // is made as the owner and sent only under the owner's authority,
        // parked until the owner hands one in when the node holds none, and
        // a delete by someone the policy does not let delete is refused
        // before commit; earlier unsent changes on the object go with the
        // delete; an owed archive denies everyone on the object, leaving the
        // document's commit history only to an owner that deleted it itself,
        // and decides
        // before a registration still owed to the creator or the
        // unregistered rule; a change already in flight lands before the
        // archive, and Vera refuses any change to an archived object.
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_DeletedGrantsNothing / INV_NoGrantAfterArchive / INV_DeletedByPermitted / INV_ArchiveAsOwner / INV_HistoryOnlyToDeleter / INV_DeleteChargesNobody / LIVE_Retired: a deleted document grants nothing, no grant outlives its archive, only whom the policy lets delete deletes it, its archive is owed and sent only as its owner, only its deleter reads its commit history, its archive counts against no actor's admission of new changes, nor the node's, nor what its transaction may stage, and its object ends archived",
        axis: Tla,
        anchor: "crates/engine/acp/src/outbox/staging.rs TransactionOutbox::stage_archive; crates/engine/acp/src/outbox/changes.rs OwedChanges::drop_unsent_on, OwedChanges::stage_archive; crates/engine/acp/src/outbox/deny.rs owed_denial, archive_actor; crates/engine/acp/src/outbox/ops.rs account, live_on; crates/engine/acp/src/outbox/changes.rs OwedChanges::stage; crates/engine/acp/src/outbox/submission.rs relationship_call; crates/database/db/src/write/autocommit/helpers.rs archive_deleted_doc; crates/engine/query/src/txn/context.rs decided_by_owed, spared_by_owed_archive, decided_by_owed_archive; crates/engine/query/src/txn/read_access.rs OverlayChecker::object_access; crates/engine/acp/src/external.rs ExternalDocumentAcp::check_doc_access",
        model_ref: "MC_ArchiveOnDelete_{Green,Green_NoDrop,Red_GrantAfterArchive,Red_DeleteWithoutPermission,Red_ArchiveAsDeleter,Red_ArchiveChargesOwner,Red_ArchiveChargesNode,Red_ArchiveChargesTxn,Red_HistoryForTheOwner,Red_NoOverlay,Red_HistoryForAll,Red_OwedRegistrationFirst,Red_UnregisteredFirst}.cfg",
        tiers: &[Boundary, Contract],
        bound_by: "crates/database/db/tests/access/external_archive.rs an_owed_archive_leaves_its_actor_the_commit_history_and_nothing_else, an_owed_archive_denies_before_an_owed_registration_or_an_unregistered_object_could_grant, a_permitted_non_owners_delete_commits_and_denies_the_document_to_everyone_at_once, a_non_owners_delete_parks_the_archive_until_the_owners_authority_appears; crates/engine/acp/src/external/archive_tests.rs a_non_owners_deletes_leave_the_owners_admission_untouched, a_node_full_of_parked_archives_still_admits_new_changes, a_transactions_deletes_leave_its_own_staging_bound_untouched",
    },
    Property {
        // An account's Vera deployment runs on every device, one active at a
        // time; a takeover without a handover voids the blocks above its cut,
        // and the light client's height goes down. The provider decides and
        // sends nothing while a certified term is unchecked, caches decisions
        // under the term it last checked, sends again exactly as signed the
        // journaled submissions the deployment no longer holds, owes again
        // through the outbox what a replay does not restore (and everything
        // after it on the same object), and fails closed for good when the
        // term may have voided more than the journal keeps. Where a replay
        // starts is written down before it begins, so one cut short is run
        // again from there; what it leaves to owe is published with the
        // checked term and blocks admission until the outbox holds it. A
        // read a term overtook is not served and is asked again once. The
        // embedder is also told once what each replay came to.
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_NoVoidDecision / INV_RevocationDenies / INV_NothingLost / INV_ReadAtOneTerm / INV_ReadRefusedOnlyOvertaken / LIVE_ResubmittedSettles / LIVE_ReadEnds: no decision is served from a voided revision, a revocation confirmed on a void block still denies, nothing a term voided is taken as kept, a read is served only at the checked term it was admitted at and refused only when two terms overtook it, what is owed again settles, and a read ends",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/follow/mod.rs Follow::admit, Follow::still, Follow::epoch, reconcile, scan, uncovered; crates/engine/vera/src/vera_rs/follow/journal.rs Journal::record, Journal::begin_replay, Journal::handled, MAX_CONFIRMATIONS, MAX_CONFIRMATION_BYTES; crates/engine/vera/src/vera_rs/follow/lost.rs lost_effects, tainted_by; crates/engine/vera/src/vera_rs/follow/report.rs TakeoverReport, Applied, Unrestorable; crates/engine/vera/src/vera_rs/provider/terms.rs Follower::check_with, Follower::publish; crates/engine/vera/src/vera_rs/provider.rs decision_state, admitted_read; crates/engine/vera/src/vera_rs/provider/term_read.rs at_one_term, ASKED_AGAIN; crates/engine/vera/src/vera_rs/provider/owed_request.rs locked_worker; crates/engine/acp/src/external/voided.rs OweAgain, VoidedEffect; backbone:acp-light-client HeaderChain::voided",
        model_ref: "MC_FollowDeployment_{Green,Green_Window,Red_KeepsCache,Red_ForgetsRevocation,Red_NoGate,Red_NoTaint,Red_AssumesWindow,Red_NoMark,Red_NoDeliveryGate,Red_CollapsesBatch,Red_NoReask,Red_NoStillCheck}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A device that was active and starts again as a backup of the
        // device that took over has its own node refuse every submission.
        // Its check of the new term sends nothing again: the voided requests
        // stay owed under the journal's replay mark, reads of a policy they
        // or an earlier term's undelivered changes are on wait, reads of
        // other policies are served, the provider's own submissions wait,
        // and once the device is active each is sent once, in its order. A
        // host forwarder relays them instead. A grant refused after its
        // authority expired is reported, not owed again (nor its carried
        // copy), unless its policy subtracts, where it stays owed.
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_BackupNeverSubmits / INV_NoUnboundReplay / INV_NothingLost / INV_AtMostOnce / INV_InSequence / INV_NoWideRead / INV_ExpiredGrantNotOwed / INV_RestrictiveGrantKept / LIVE_BackupServes / LIVE_ActiveChecks: a backup's check submits nothing, a hybrid replay needs a certified signer binding, what a term voided is neither lost nor executed twice nor overtaken by a later request, no read sees past a waiting revocation or an earlier term's undelivered one, an expired grant that only gives access is not owed again and one that takes access away is, other reads are served on the backup whether or not an earlier term left changes owed, and the term is checked once the device stays active with a certified signer binding",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/follow/mod.rs reconcile, restricting, Replay, Replayed, Follow::admit, Follow::admit_read, Follow::defer, Follow::update; crates/engine/vera/src/vera_rs/follow/deferral.rs Deferral::of, Deferral::covers, ReadScope; crates/engine/vera/src/vera_rs/follow/chain.rs ProviderChain::send_and_confirm, ProviderChain::require_replay_signing_key, ProviderChain::subtracts, replay_bound; crates/engine/vera/src/vera_rs/follow/subtraction.rs record_subtracts; crates/engine/vera/src/vera_rs/follow/lost.rs single_effect; crates/engine/vera/src/vera_rs/follow/lapse.rs lapsed; crates/engine/vera/src/vera_rs/provider/terms.rs Follower::check_with; crates/engine/vera/src/vera_rs/provider.rs admitted_to_read, admitted_read, decision_state; crates/engine/vera-embedded/src/submission.rs client_error, not_relayed; crates/engine/vera/src/vera_rs/client.rs node_error",
        model_ref: "MC_FollowDeploymentStandby_{Green,Green_Relay,Red_SendsOnBackup,Red_ForgetsMark,Red_SendsTwice,Red_NewFirst,Red_ReadsVoided,Red_RefusesAllReads,Red_OwesExpired,Red_ReadsEarlier,Red_RefusesWithEarlier,Red_DropsRestrictive,Red_KeepsCarried,Red_UnboundReplay}.cfg",
        tiers: &[Contract],
        bound_by: "crates/engine/vera/src/vera_rs/follow/standby_tests.rs a_backup_keeps_what_a_term_voided_owed_and_sends_it_once_when_active, a_later_term_checks_what_an_earlier_one_left_waiting, a_waiting_request_whose_authority_expired_is_reported_and_not_owed_again, a_backup_serves_reads_an_earlier_terms_owed_changes_cannot_see, a_grant_refused_at_its_exp_second_or_in_a_subtracting_policy_stays_owed; crates/engine/vera/src/vera_rs/follow/deferral_tests.rs a_waiting_request_refuses_every_read_of_its_policy_and_none_of_another, a_waiting_revocation_or_archive_refuses_reads_of_its_policy, a_waiting_registration_list_refuses_reads_of_its_policy, a_change_an_earlier_term_left_owed_joins_the_scope; crates/engine/vera/src/vera_rs/follow/subtraction_tests.rs a_create_rule_that_subtracts_lets_a_grant_take_access_away; crates/engine/vera/src/vera_rs/follow/lost_tests.rs an_expired_grant_an_earlier_term_left_owed_is_reported_and_owed_no_more; crates/engine/vera/src/vera_rs/follow/standby_rpc_tests.rs a_backup_reached_over_rpc_defers_the_check_and_serves_other_reads; crates/engine/vera-embedded/tests/hosted_node/backup_owed.rs a_stopped_active_device_starts_as_a_backup_with_what_the_switch_voided_owed, a_hybrid_replay_waits_when_the_certified_cut_removed_its_binding; crates/engine/vera-embedded/tests/hosted_node/backup_owed_rpc.rs a_provider_over_rpc_keeps_what_the_switch_voided_owed_while_its_node_is_a_backup",
    },
    Property {
        // A takeover report is not an internal count: the embedder is told
        // once per checked term, by the call that checks it, which
        // submissions were applied again, which are owed again, and which
        // cannot be restored, with the cut of that term. A check that failed
        // closed says so. A call that only delivers reports nothing more.
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_Classified / INV_Published / INV_PublishedOnce / INV_Complete / INV_CutOfTerm / INV_ClosedNamed / LIVE_Reported: every replayed submission is classified as applied again, owed again or unrestorable, an unrestorable outcome carries its reason, a checked term is reported once, after every replay and with the owed ones, under the cut of its own term, and a check that failed closed says so",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/follow/report.rs TakeoverReport, Applied, Unrestorable; crates/engine/vera/src/vera_rs/follow/mod.rs reconcile, first_check; crates/engine/vera/src/vera_rs/follow/lost.rs lost_effects; crates/engine/vera/src/vera_rs/provider/terms.rs Follower::check_with, Follower::certificate, Follower::owed_effects, Follower::publish, takeover_report; crates/engine/vera/src/vera_rs/follow/journal.rs Journal::close; crates/foundation/events/src/event.rs AcpTakeoverReconciledData",
        model_ref: "MC_TakeoverReport_{Green,Red_NoPublish,Red_NoReason,Red_Early,Red_Duplicate,Red_DropsOwed,Red_NewestCut,Red_UnnamedClosed,Red_UnrecordedClose}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The vera provider drives a journaled submission to its receipt:
        // ask, send when no send is known to have arrived, ask again, under
        // one deadline. A send that timed out may have been admitted, so it
        // is sent again; the node spends a sequence once, so the request
        // takes effect at most once. A call ends early only on a failure
        // that cannot pass. The journal keeps the request until a receipt is
        // acknowledged, so a later call confirms what an earlier one could
        // not, also after the node dropped an admitted copy.
        family: "ACP soundness + revocation + dual-path commits",
        name: "INV_AtMostOneEffect / INV_ConfirmedHasEffect / INV_NoEarlyGiveUp / INV_RetainedUntilConfirmed / LIVE_UndisturbedCallConfirms / LIVE_RecalledConfirms: a pending submission is resent until confirmed, takes effect once, is given up only at its deadline or on a failure that cannot pass, stays journaled until confirmed, and is confirmed by a later call when an earlier one was cut short",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/provider/submission.rs resolve_pending, recover_pending, send_tx_with_sequence; crates/engine/vera/src/vera_rs/receipt_wait.rs until_receipt; crates/engine/vera/src/vera_rs/client.rs retryable; crates/engine/vera/src/vera_rs/worker.rs acknowledge; crates/engine/vera-embedded/src/submission.rs",
        model_ref: "MC_PendingSubmission_{Green,Green_Recalled,Red_NoResend,Red_NoDedupe,Red_GivesUpEarly,Red_ForgetsOnTimeout,Red_Recalled_Forgets}.cfg",
        tiers: &[Boundary],
        bound_by: "",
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
