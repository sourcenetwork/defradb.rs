#!/usr/bin/env python3
"""Qualify the native consumer; raw output and fixture state stay in RUNNER_TEMP.

Reading the manifests needs Python 3.11+ or the tomli package; so does test-native-consumer.py.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

try:
    import tomllib
except ModuleNotFoundError:
    try:
        import tomli as tomllib
    except ModuleNotFoundError:
        sys.exit("native-consumer.py needs Python 3.11+ or the tomli package to read Cargo manifests")

SDK_MANIFESTS = ("crates/engine/vera/Cargo.toml", "tools/integration-test/Cargo.toml")
# Crates built against the unpublished Vera node crates the harness also uses.
NODE_MANIFESTS = ("crates/engine/vera-embedded/Cargo.toml",)
# The vera.rs repository on github.com under every scheme, user, port and letter case: Cargo resolves
# those spellings to the same source. Another host is another source. Matching more spellings than
# Cargo equates only adds declarations that must carry the pin.
VERA_URL = re.compile(
    r"(?:[a-z][a-z0-9+.-]*://)?(?:[^@/]*@)?(?:www\.)?github\.com(?::\d+)?[:/]+sourcenetwork/vera\.rs(?:\.git)?/?"
    r"(?:[?#].*)?",
    re.IGNORECASE)
SDK_CRATES = ("vera-client", "vera-domain", "vera-modules")
# Published with the SDK crates and declared under another name (`acp-light-client`).
LIGHT_CLIENT = "vera-light-client"
DEPENDENCY_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")
UNIT_NAMES = (
    "bearer::caller_tests::a_delegation_names_its_signer_only_to_the_worker_and_deployment_it_was_made_for",
    "bearer::caller_tests::a_plain_delegation_outside_its_window_names_the_window_and_the_provider_time",
    "bearer::caller_tests::an_identity_token_is_not_a_delegation",
    "bearer::key_types::a_registered_ed25519_or_p256_identity_gets_a_delegation_vera_rs_verifies",
    "bearer::request::tests::a_binding_made_from_the_reported_audience_is_taken_for_its_command",
    "bearer::request::tests::a_request_delegation_for_another_genesis_is_refused_where_the_genesis_is_known",
    "bearer::request::tests::a_request_delegation_holds_from_the_clock_skew_allowance_before_it_was_issued",
    "bearer::request::tests::a_request_delegation_is_not_a_callers_credential",
    "bearer::request::tests::a_request_delegation_is_taken_for_its_request_and_no_other",
    "bearer::request::tests::a_request_delegation_lasts_no_longer_than_vera_rs_keeps_a_request_open",
    "bearer::request::tests::a_request_delegation_outside_its_window_names_the_window_and_the_provider_time",
    "bearer::request::tests::vera_rs_takes_the_token_as_its_own_builder_makes_it",
    "client::tests::a_backup_nodes_refusal_over_http_is_a_standby",
    "client::tests::http_status_retains_its_typed_cause_and_is_retryable",
    "client::tests::injected_transport_keeps_the_submission_and_receipt_checks",
    "client::tests::rpc_binds_response_and_requires_a_result",
    "client::tests::rpc_enforces_declared_and_streamed_byte_limits",
    "client::tests::stalled_transport_times_out_and_transient_rpc_errors_are_retryable",
    "client::tests::submission_id_must_match_locally_signed_bytes",
    "client::tests::transport_failures_say_whether_the_call_may_be_sent_again",
    "delegation_parity::a_policy_identifier_parses_as_vera_rs_client_parses_it",
    "delegation_parity::the_acp_precompile_is_the_one_vera_rs_client_names",
    "follow::chain::tests::a_replay_outlasts_its_ask_and_its_send",
    "follow::deferral::tests::a_change_an_earlier_term_left_owed_joins_the_scope",
    "follow::deferral::tests::a_waiting_registration_list_refuses_reads_of_its_policy",
    "follow::deferral::tests::a_waiting_request_refuses_every_read_of_its_policy_and_none_of_another",
    "follow::deferral::tests::a_waiting_revocation_or_archive_refuses_reads_of_its_policy",
    "follow::effect::policy_creation_tests::a_lost_policy_creation_names_its_derived_id",
    "follow::effect::tests::a_registration_with_relationships_is_owed_again_with_them",
    "follow::effect::tests::a_voided_batch_keeps_every_archive_it_carried_and_counts_the_rest",
    "follow::effect::tests::an_archive_and_other_requests_are_told_apart",
    "follow::effect::tests::a_transfer_is_read_back_with_its_new_owner_and_its_delegation",
    "follow::effect::tests::registrations_and_relationship_changes_are_read_back_with_their_delegation",
    "follow::holder::tests::a_revision_of_another_term_is_accepted_from_any_listed_device",
    "follow::holder::tests::a_revision_of_the_certified_term_signed_by_another_device_is_refused",
    "follow::journal::tests::a_failed_write_leaves_what_the_journal_reports_as_it_was",
    "follow::journal::tests::a_gap_in_the_sequences_is_refused",
    "follow::journal::tests::a_journal_begun_for_a_worker_that_signed_before_cannot_vouch_for_those_requests",
    "follow::journal::tests::a_marked_replay_keeps_its_entries_until_the_term_is_checked",
    "follow::journal::tests::an_uncovered_journal_is_reopened_after_its_own_state_rebuilds_it",
    "follow::journal::tests::entries_survive_a_reopen_and_a_new_worker_starts_with_no_floor",
    "follow::journal::tests::pruning_keeps_the_newest_entries_and_records_the_floor_before_it_removes",
    "follow::journal::tests::the_term_checked_what_is_owed_and_a_closure_are_kept",
    "follow::lapse::tests::a_delegation_holds_through_its_exp_second_as_vera_judges_it",
    "follow::lapse::tests::the_earlier_of_the_delegation_and_the_identity_ends_the_authority",
    "follow::lost::tests::a_policy_creation_refused_because_the_policy_is_there_is_held_not_lost",
    "follow::lost::tests::a_refused_archive_is_owed_again_and_nothing_is_unrestorable",
    "follow::lost::tests::a_refused_batch_owes_its_archives_and_counts_what_it_could_not_read",
    "follow::lost::tests::a_refused_replay_taints_the_later_ones_on_its_object_only",
    "follow::lost::tests::an_expired_grant_an_earlier_term_left_owed_is_reported_and_owed_no_more",
    "follow::lost::tests::what_was_owed_before_a_replay_stopped_still_taints",
    "follow::owed::tests::a_lost_change_is_owed_as_its_delegations_issuer_under_the_key_the_node_holds_or_the_delegation",
    "follow::owed::tests::a_lost_transfer_is_owed_again_as_a_transfer_to_the_same_owner",
    "follow::standby_rpc_tests::a_backup_reached_over_rpc_defers_the_check_and_serves_other_reads",
    "follow::standby_tests::a_backup_keeps_what_a_term_voided_owed_and_sends_it_once_when_active",
    "follow::standby_tests::a_backup_serves_reads_an_earlier_terms_owed_changes_cannot_see",
    "follow::standby_tests::a_grant_refused_at_its_exp_second_or_in_a_subtracting_policy_stays_owed",
    "follow::standby_tests::a_later_term_checks_what_an_earlier_one_left_waiting",
    "follow::standby_tests::a_waiting_request_whose_authority_expired_is_reported_and_not_owed_again",
    "follow::subtraction::tests::a_create_rule_key_the_walk_does_not_know_counts_as_subtracting",
    "follow::subtraction::tests::a_create_rule_that_subtracts_lets_a_grant_take_access_away",
    "follow::subtraction::tests::a_permission_key_the_walk_does_not_know_counts_as_subtracting",
    "follow::subtraction::tests::a_permission_that_subtracts_lets_a_grant_take_access_away",
    "follow::subtraction::tests::a_permission_with_no_authored_expression_does_not_subtract",
    "follow::subtraction::tests::a_policy_in_another_format_counts_as_subtracting",
    "follow::subtraction::tests::a_policy_that_subtracts_nowhere_only_gives_access_by_a_grant",
    "follow::subtraction::tests::a_record_that_cannot_be_read_counts_as_subtracting",
    "follow::subtraction::tests::a_relation_named_with_a_dash_does_not_subtract",
    "follow::subtraction::tests::a_resource_key_the_walk_does_not_know_counts_as_subtracting",
    "follow::subtraction::tests::a_resource_named_with_a_dash_does_not_subtract",
    "follow::tests::a_checked_term_is_published_with_what_it_leaves_to_owe",
    "follow::tests::a_journal_begun_after_the_worker_signed_cannot_vouch_for_a_void_reaching_back",
    "follow::tests::a_missing_registration_and_grant_are_sent_again_and_what_is_refused_is_owed_in_order",
    "follow::tests::a_read_that_a_term_check_overtook_is_refused",
    "follow::tests::a_refused_revocation_whose_answer_was_lost_is_still_owed_after_a_restart",
    "follow::tests::a_replay_an_earlier_term_left_unfinished_is_sent_again_under_the_next",
    "follow::tests::a_replay_cut_short_still_owes_what_it_learnt_and_taints_its_object",
    "follow::tests::a_revocation_on_a_void_block_that_is_refused_again_is_owed_as_a_delete",
    "follow::tests::a_term_that_voided_nothing_of_this_node_is_checked_at_once",
    "follow::tests::a_void_archive_that_is_refused_again_is_owed_again",
    "follow::tests::a_void_older_than_the_journal_fails_closed_for_good",
    "follow::tests::a_void_within_the_journal_after_pruning_is_checked",
    "follow::tests::every_term_is_a_new_epoch_for_cached_decisions",
    "follow::tests::whatever_names_a_request_sent_again_learns_what_it_came_to",
    "foreign_home_trust::tests::a_block_signed_by_a_device_the_committee_does_not_list_is_refused",
    "foreign_home_trust::tests::a_committee_of_another_genesis_is_refused",
    "foreign_home_trust::tests::a_homes_committee_of_epoch_zero_verifies_its_blocks_with_no_key_before_it",
    "foreign_home_trust::tests::a_trust_whose_commitment_differs_is_refused_before_any_read",
    "header_catchup::tests::a_failed_head_lookup_keeps_the_subscription_opened_first",
    "header_catchup::tests::a_head_older_than_the_light_clients_freshness_limit_is_not_sent",
    "later_links::a_later_link_reaches_a_parent_a_registration_may_not",
    "outcome_note::tests::a_failed_staging_cleanup_does_not_mask_the_primary_write_error",
    "outcome_note::tests::a_note_of_another_version_is_refused",
    "outcome_note::tests::a_noted_outcome_is_revised_to_what_a_replay_came_to",
    "outcome_note::tests::a_recorded_hash_reads_its_own_outcome_and_no_other",
    "outcome_note::tests::a_request_noted_again_keeps_its_latest_outcome_once",
    "outcome_note::tests::an_outcome_of_an_earlier_request_with_the_same_bytes_is_not_the_callers",
    "outcome_note::tests::an_outcome_survives_a_reopen_and_the_oldest_is_pushed_out",
    "provider::audience_tests::a_provider_checks_the_genesis_identity_it_reports",
    "provider::assignments::tests::position_floor_rejects_replays_and_accepts_a_verified_new_term",
    "provider::bound_registration::tests::startup_legacy_and_twin_cannot_send_a_bound_request",
    "provider::exact_relationship::tests::a_previous_owners_grant_is_not_issued_by_the_new_owner",
    "provider::exact_relationship::tests::a_proof_at_another_root_answers_nothing",
    "provider::exact_relationship::tests::an_absent_owner_refuses_as_a_registered_document_does",
    "provider::exact_relationship::tests::an_observation_overtaken_at_every_ask_ends_in_the_refusal",
    "provider::exact_relationship::tests::an_overtaken_observation_is_asked_again_at_one_root",
    "provider::exact_relationship::tests::busy_rpc_error_inside_exact_relationship_retries_and_maps_to_unavailable",
    "provider::exact_relationship::tests::lagging_proof_retries_immediately_without_evicting_fresher_cache",
    "provider::exact_relationship::tests::light_block_term_decodes_term_and_guards_term_switch_cache_invalidation",
    "provider::exact_relationship::tests::only_a_verified_record_of_the_grant_answers",
    "provider::exact_relationship::tests::parse_policy_clamps_height_only_when_roots_match",
    "provider::exact_relationship::tests::real_light_client_reconciles_synchronously_and_maps_overtaken_errors",
    "provider::exact_relationship::tests::stale_cached_policy_root_evicts_and_succeeds_on_next_attempt",
    "provider::exact_relationship::tests::unauthorized_target_returns_denied_despite_concurrent_object_error",
    "provider::foreign::tests::a_decision_at_another_state_is_not_kept_under_the_requested_key",
    "provider::foreign::tests::a_home_is_read_only_once_its_genesis_is_proven",
    "provider::foreign::home_tests::the_observer_keeps_an_unread_home_provable",
    "provider::foreign::home_tests::the_observer_keeps_the_anchor_a_read_recorded_while_it_proved",
    "provider::foreign::home_tests::an_answer_in_another_term_is_asked_again_and_never_counts",
    "provider::foreign::home_tests::an_answer_at_another_historys_revision_never_counts",
    "provider::foreign::home_tests::a_home_that_changes_history_during_a_read_refuses_the_answer",
    "provider::foreign::home_tests::an_answer_at_a_stale_revision_is_unavailable",
    "provider::foreign::home_tests::an_owner_answer_is_reused_within_its_verified_state",
    "provider::foreign::home_tests::a_newer_answer_keeps_the_held_revision_readable",
    "provider::foreign::home_tests::a_newer_owner_answer_is_not_cached_under_the_requested_state",
    "provider::foreign::home_tests::an_answer_at_a_superseded_root_is_asked_again",
    "provider::foreign::home_tests::an_answer_at_a_newer_proven_revision_counts",
    "provider::foreign::home_tests::a_record_of_the_home_stays_cached_while_its_root_is_unchanged",
    "provider::foreign::home_tests::a_cached_record_at_an_unchanged_root_is_read_at_the_fresh_height",
    "provider::foreign::home_tests::a_home_that_changes_to_another_history_is_refused_for_good",
    "provider::foreign::home_tests::a_home_on_the_configured_history_is_read_at_each_new_revision",
    "provider::foreign::home_tests::a_home_serving_another_history_is_refused_before_any_evidence",
    "provider::genesis::tests::a_genesis_identity_is_taken_only_from_a_proven_first_block",
    "provider::lineage::tests::a_revision_beyond_the_genesis_span_is_proven_from_an_anchor",
    "provider::lineage::tests::a_proof_that_verifies_neither_genesis_is_retryable",
    "provider::lineage::tests::a_read_that_started_earlier_does_not_drop_a_kept_anchor",
    "provider::lineage::tests::a_pruned_home_proves_from_an_anchor_it_retains",
    "provider::lineage::tests::a_revision_in_an_epoch_the_home_has_not_proven_is_unavailable",
    "provider::lineage::tests::a_revision_is_proven_from_the_newest_anchor_below_it",
    "provider::lineage::tests::an_anchor_a_later_term_voided_refuses_nothing",
    "provider::lineage::tests::another_history_under_the_same_key_is_refused",
    "provider::owed_request::tests::a_recorded_hash_names_the_request_and_bytes_alone_do_not",
    "provider::owed_request::tests::without_a_hash_the_bytes_name_the_request",
    "provider::reach::tests::a_transport_failure_is_told_from_an_answer",
    "provider::recovery_tests::a_journal_closed_for_good_is_not_recovered",
    "provider::recovery_tests::a_pass_a_second_outbox_joined_leaves_the_term_unrecorded",
    "provider::recovery_tests::an_uncovered_journal_recovers_through_the_outbox_under_the_same_worker",
    "provider::registration_list::tests::a_list_beyond_what_vera_rs_applies_at_once_is_not_built",
    "provider::registration_list::tests::a_list_carries_each_registration_in_order_under_one_token",
    "provider::registration_list::tests::a_malformed_policy_identifier_reports_the_typed_policy_id_error",
    "provider::term_read::tests::a_failed_read_and_a_refused_admission_are_returned_as_they_are",
    "provider::term_read::tests::a_read_a_term_overtook_is_asked_again_at_the_checked_term",
    "provider::term_read::tests::a_read_no_term_overtook_is_answered_once",
    "provider::term_read::tests::a_read_overtaken_at_every_ask_ends_in_the_refusal",
    "provider::terms::tests::a_check_that_failed_closed_says_why_even_with_nothing_replayed",
    "provider::terms::tests::a_lost_policy_creation_is_named_with_its_creator",
    "provider::terms::tests::the_event_keeps_what_is_owed_again_and_the_cut_of_its_term",
    "provider::signer_tests::a_create_left_in_the_journal_is_reported_for_its_policy",
    "provider::signer_tests::a_pending_hybrid_create_is_reported_for_its_policy",
    "provider::signer_tests::a_signature_vera_rs_would_refuse_is_never_sent",
    "provider::signer_tests::the_drainer_sends_nothing_while_the_provider_is_not_admitted",
    "provider::signer_tests::the_provider_signs_its_delegations_through_its_signer",
    "provider::tests::a_request_token_under_either_issuer_spelling_is_passed_through",
    "provider::tests::resolve_registered_or_passthrough_bearer_token_builds_local_secp256k1_token",
    "provider::tests::resolve_registered_or_passthrough_bearer_token_uses_request_token_for_remote_identity",
    "provider::tests::root_bound_cache_survives_empty_blocks_and_invalidates_on_root_or_height_regression",
    "provider::tests::trusted_consensus_key_is_required_before_connecting",
    "provider::transport_tests::a_node_that_serves_no_header_fails_as_an_unreachable_url_does",
    "provider::transport_tests::a_trust_period_below_the_floor_is_refused_before_contacting_vera",
    "provider::transport_tests::an_invalid_trusted_key_is_refused_before_a_transport_is_used",
    "provider::verified::tests::a_decision_the_chain_overtook_is_asked_again",
    "provider::verified::tests::a_late_read_is_told_from_a_wrong_one",
    "provider::verified::tests::a_non_followed_startup_waits_for_the_stream_alone",
    "provider::verified::tests::a_read_at_a_stale_revision_fails_once_the_patience_is_spent",
    "provider::verified::tests::a_read_at_a_stale_revision_waits_for_the_next_and_is_answered",
    "provider::verified::tests::a_read_overtaken_at_every_ask_returns_the_refusal_after_the_last",
    "provider::verified::tests::a_read_the_chain_overtook_is_asked_again_until_answered",
    "provider::verified::tests::a_read_the_node_answered_late_is_asked_again_until_answered",
    "provider::verified::tests::a_read_the_node_answered_late_once_is_answered_on_the_wall_clock",
    "provider::verified::tests::a_slow_busy_node_spends_patience_early",
    "provider::verified::tests::a_stream_header_ends_the_startup_race_while_the_witness_waits",
    "provider::verified::tests::another_node_error_is_returned_at_the_first_ask",
    "provider::verified::tests::any_other_error_is_returned_at_the_first_ask",
    "provider::verified::tests::busy_retries_of_two_readers_are_spread",
    "provider::verified::tests::busy_retries_stay_within_patience",
    "provider::verified::tests::late_and_overtaken_answers_are_counted_apart",
    "provider::verified::tests::missed_startup_challenges_back_off_and_the_local_witness_ends_the_race",
    "provider::verified::tests::reconcile_overtaken_root_uses_head_when_already_caught_up_and_handles_terms",
    "provider_commands::request_bearer_tests::a_remote_identity_acts_with_the_token_its_request_carries",
    "provider_commands::request_bearer_tests::the_node_holds_a_registered_local_key_and_not_a_request_token",
    "receipt_wait::tests::a_header_verified_while_the_request_is_sent_still_ends_the_wait",
    "receipt_wait::tests::a_receipt_is_asked_for_at_the_next_verified_height_and_not_after_a_sleep",
    "receipt_wait::tests::with_no_header_each_wait_ends_at_its_fallback_and_an_unheard_send_is_sent_again",
    "provider::sealed_bulletin::tests::a_new_holder_below_the_old_head_requires_a_new_term_check",
    "provider::tests::staged_worker_requires_a_binding_proof_at_the_certified_holder_advance",
    "worker::tests::a_failed_reservation_rename_removes_only_its_staging_file",
    "worker::tests::a_fresh_sdk_signer_cannot_adopt_an_old_reservation",
    "worker::tests::a_worker_reopened_without_a_retained_keyring_activates_a_certified_rotation",
    "worker::tests::an_old_backup_keeps_its_journal_identity_but_can_miss_an_attempt",
    "worker::tests::an_unbound_pending_wire_cannot_be_retagged",
    "worker::tests::configured_hybrid_signing_keeps_the_pending_command_and_sequence",
    "worker::tests::enrollment_reconciliation_requires_the_exact_first_generation_key",
    "worker::tests::handoff_outlives_the_sdk_slot_and_replay_journal",
    "worker::tests::journal_identity_distinguishes_a_new_directory_using_the_same_signer",
    "worker::tests::pending_request_and_identity_survive_reopen",
    "worker::tests::pending_rotation_keeps_the_signature_of_the_key_it_replaces",
    "worker::tests::reservation_recovers_before_an_identical_caller_can_use_the_slot",
    "worker::tests::uncertain_reservation_write_disables_the_worker_until_reopen",
    "worker::tests::worker_reopen_cleans_the_reservation_orphan_before_allowing_use",
)
UNIT_TESTS = tuple("vera_rs::" + name for name in UNIT_NAMES)
LIVE_CASES = (
    ("policy-lifecycle", "policy_generations::native_protected_collection_keeps_revocations_across_relation_recreation"),
    ("node-builder", "node_builder::node_built_with_vera_enforces_verified_document_access"),
    ("node-provider", "node_builder::node_built_with_a_host_provider_enforces_verified_document_access"),
    ("actor-spelling", "actor_spelling::either_spelling_of_a_secp256k1_actor_is_one_vera_actor"),
    ("archived-record", "verified_records::archived_owner_record_does_not_authorize_access"),
    ("permission-rules", "verified_records::native_permissions_honor_policy_exclusions_and_cross_object_rules"),
    ("worker-recovery", "native_worker::native_worker_recovers_pending_and_rejected_submissions"),
    ("provider-recovery", "native_worker::native_provider_recovers_pending_before_concurrent_requests"),
    ("in-process-archived-record", "in_process::in_process_archived_owner_record_does_not_authorize_access"),
    ("in-process-permission-rules", "in_process::in_process_permissions_are_proven_and_end_with_the_node"),
    ("in-process-provider-recovery", "in_process::in_process_provider_recovers_pending_before_concurrent_requests"),
    ("in-process-command-kinds", "command_kinds::in_process_every_command_and_subject_kind_is_taken"),
    ("in-process-request-bound", "request_bound::the_chain_executes_a_request_bound_delegation_for_its_command_only"),
    ("in-process-owed-note", "owed_note::a_command_that_resolves_a_journaled_request_with_its_bytes_notes_the_outcome"),
    ("in-process-owed-order", "owed_order::a_grant_still_in_flight_cannot_land_after_the_revocation_that_follows_it"),
    ("smoke", "smoke::rust_vera_smoke"),
    ("policy-administration", "policy_lifecycle::rust_vera_policy_lifecycle"),
    ("compartments", "compartments::rust_vera_compartments"),
)
CARGO = ["cargo", "+1.100.0"]
BUILD = ["--release", "--frozen"]
PROFILES = ("release", "release-fast")
PUBLIC_FIELDS = ("phase", "exit_code", "seconds", "passed", "panic_site", "error")


def public_phase(record):
    return {key: record[key] for key in PUBLIC_FIELDS if key in record}


def panic_site(log):
    pattern = re.compile(r"panicked at (?:[^\n]*[/\\])?([A-Za-z0-9_-]+\.rs):(\d+):(\d+):")
    with log.open() as stream:
        for line in stream:
            match = pattern.search(line)
            if match is not None:
                file, row, column = match.groups()
                return {"file": file, "line": int(row), "column": int(column)}
    return None


class Guard(ValueError):
    """A check of this driver that refused to go on, with a fixed message that names no path or value."""


def guard_failure(error):
    """The public name of a guard this driver raised itself.

    Only `Guard` and the driver's own phase failure are named. Anything else comes from a library
    and may carry private text: a decoding error holds the bytes it could not read, and a path
    error holds both paths.
    """
    if type(error) is Guard and len(error.args) == 1 and isinstance(error.args[0], str):
        return {"error": error.args[0]}
    if type(error) is RuntimeError and error.args == ("qualification phase failed",):
        return {"error": error.args[0]}
    return {}


def dependencies(text):
    """Yield the name and specification of every dependency a manifest declares.

    The manifest is parsed as TOML, so a dependency is read the same however it is written: inline, as
    its own table, with dotted or quoted keys. Only Cargo's dependency tables are read: the package's,
    the workspace's and each target's. Features and metadata may name anything.
    """
    manifest = tomllib.loads(text)
    targets = manifest.get("target", {})
    scopes = [manifest, manifest.get("workspace", {}), *(targets.values() if isinstance(targets, dict) else ())]
    for scope in scopes:
        for kind in DEPENDENCY_TABLES:
            table = scope.get(kind, {}) if isinstance(scope, dict) else {}
            yield from table.items() if isinstance(table, dict) else ()


def git_pins(text):
    """Return the immutable revision of every Vera git dependency in a manifest."""
    pins = []
    for _, spec in dependencies(text):
        source = spec.get("git") if isinstance(spec, dict) else None
        if not isinstance(source, str) or VERA_URL.fullmatch(source) is None:
            continue
        pin = spec.get("rev")
        if not isinstance(pin, str) or re.fullmatch(r"[0-9a-f]{40}", pin) is None:
            raise Guard("SDK revision must be immutable")
        pins.append(pin)
    return pins


def sdk_versions(text):
    """Return the version of every published SDK crate a manifest depends on.

    A crate must be declared as `name = "x.y.z"` or, under any name, as `{ version = "x.y.z" }`
    with optional `features` and `default-features`: a crate may disable unneeded default features
    or enable a test-only feature on a dev-dependency. Any other form, a crate under another name
    without a version, and one crate declared at two versions are refused, not skipped. A crate's
    versions are returned once, however many times it is declared.
    """
    versions = {}
    for name, spec in dependencies(text):
        crate = spec.get("package", name) if isinstance(spec, dict) else name
        if crate not in SDK_CRATES:
            continue
        if isinstance(spec, str):
            version = spec
        elif isinstance(spec, dict) and not set(spec) - {"package", "version", "features", "default-features"}:
            version = spec.get("version")
            features = spec.get("features", [])
            default_features = spec.get("default-features", True)
            if (
                not isinstance(features, list)
                or not all(isinstance(feature, str) for feature in features)
                or not isinstance(default_features, bool)
            ):
                version = None
        else:
            version = None
        if not isinstance(version, str) or re.fullmatch(r"\d+\.\d+\.\d+", version) is None:
            raise Guard("published native SDK declarations must be plain versions")
        if versions.setdefault(crate, version) != version:
            raise Guard("a published native SDK crate is declared at two versions")
    return list(versions.values())


def light_client_versions(text):
    """Return the version of every light client declaration in a manifest.

    The light client must be declared as `vera-light-client = "x.y.z"` or, under any name, as
    `{ package = "vera-light-client", version = "x.y.z" }`. Any other form, a git source or another
    key included, is refused, not skipped.
    """
    versions = []
    for name, spec in dependencies(text):
        if isinstance(spec, dict):
            if spec.get("package", name) != LIGHT_CLIENT:
                continue
            version = spec.get("version")
            if set(spec) - {"package", "version"}:
                version = None
        elif name == LIGHT_CLIENT:
            version = spec
        else:
            continue
        if not isinstance(version, str) or re.fullmatch(r"\d+\.\d+\.\d+", version) is None:
            raise Guard("the light client declaration must be a plain published version")
        versions.append(version)
    return versions


def revision(root):
    """Return the pinned Vera harness revision after checking the SDK and node crate declarations."""
    pins, versions, light = set(), [], []
    for name in SDK_MANIFESTS:
        text = (root / name).read_text()
        pins.update(git_pins(text))
        versions += sdk_versions(text)
        light += light_client_versions(text)
    if len(versions) != 6 or len(light) != 1 or len(set(versions + light)) != 1:
        raise Guard("published native SDK declarations disagree or are missing")
    if len(pins) != 1:
        raise Guard("native harness revision is missing or ambiguous")
    pin = next(iter(pins))
    for name in NODE_MANIFESTS:
        text = (root / name).read_text()
        if set(git_pins(text)) != {pin}:
            raise Guard("node crates and the native harness pin different Vera revisions")
        if set(light_client_versions(text)) - set(light):
            raise Guard("node crates and the SDK declare different light client versions")
    return pin


def runtime_revision(value):
    if not isinstance(value, str) or re.fullmatch(r"[0-9a-f]{40}", value) is None:
        raise Guard("runtime revision must be a full lowercase commit SHA")
    return value


def clean_environment(environ):
    env = dict(environ)
    exact = {"RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTDOCFLAGS", "CARGO_ENCODED_RUSTDOCFLAGS",
             "RUSTC", "RUSTDOC", "RUSTUP_TOOLCHAIN", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
             "CARGO_INCREMENTAL", "CARGO_BUILD_INCREMENTAL", "CARGO_BUILD_JOBS", "CARGO_BUILD_TARGET", "CARGO_TARGET_DIR",
             "CARGO_BUILD_RUSTFLAGS", "RUST_LOG", "VERAD_BINARY", "VERA_TRACE_SPANS"}
    for key in list(env):
        if key in exact or key.startswith(("CARGO_PROFILE_", "CARGO_BUILD_RUSTC", "CARGO_BUILD_RUSTDOC",
                                          "DEFRA_", "DEFRADB_", "VERA_E2E_", "ORBIS_LOCAL_STORAGE_")) or (
                key.startswith("CARGO_TARGET_") and key.endswith("_RUSTFLAGS")):
            del env[key]
    # The node harness observes INFO-level HTTP and P2P readiness events.
    env.update(CARGO_TERM_COLOR="never", RUST_LOG="info")
    # defra-node otherwise stamps the commit and a per-second build time, so it and every crate
    # above it rebuilt on every run. Nothing in the qualification reads either value.
    env.update(DEFRA_NODE_BUILD_TIME_OVERRIDE="native-consumer", DEFRA_NODE_GIT_HASH_OVERRIDE="native-consumer",
               DEFRA_NODE_GIT_DIRTY_OVERRIDE="")
    return env


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            value.update(chunk)
    return value.hexdigest()


def artifact(log, name, target):
    found = []
    with log.open() as stream:
        for line in stream:
            try:
                item = json.loads(line)
            except ValueError:
                continue
            if item.get("reason") == "compiler-artifact" and item.get("target", {}).get("name") == name and item.get("executable"):
                if item["profile"]["debug_assertions"]:
                    raise Guard("non-release artifact")
                path = Path(item["executable"]).resolve()
                path.relative_to(target.resolve())
                found.append(path)
    if len(found) != 1 or not found[0].is_file():
        raise Guard("expected one executable")
    return found[0]


def passed_tests(log, expected):
    names, summaries = [], []
    with log.open() as stream:
        for line in stream:
            match = re.fullmatch(r"test ([a-zA-Z0-9_:]+) \.\.\. ok\n?", line)
            if match:
                names.append(match[1])
            match = re.match(r"test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored;", line)
            if match:
                summaries.append(tuple(map(int, match.groups())))
    if sorted(names) != sorted(expected) or summaries != [(len(expected), 0, 0)]:
        raise Guard("test selection or result differs")
    return len(names)


def source(root):
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True, stderr=subprocess.PIPE).strip()
    dirty = subprocess.check_output(["git", "status", "--porcelain", "--untracked-files=no"], cwd=root, stderr=subprocess.PIPE)
    if dirty:
        raise Guard("tracked source changed")
    return {"revision": head, "lock_sha256": digest(root / "Cargo.lock")}


def stop_group(child):
    try:
        os.killpg(child.pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        child.poll()
        try:
            os.killpg(child.pid, 0)
        except ProcessLookupError:
            return
        time.sleep(0.05)
    try:
        os.killpg(child.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    child.wait()


def interrupted(_signal, _frame):
    raise KeyboardInterrupt


class Runner:
    def __init__(self, root, vera, temporary, runtime_ref=None, cache_dir=None, profile="release"):
        self.root, self.vera, self.profile = root, vera, profile
        self.sdk_revision = revision(root)
        expected = self.sdk_revision if runtime_ref is None else runtime_revision(runtime_ref)
        self.sources = {"defra": source(root), "vera": source(vera)}
        if self.sources["vera"]["revision"] != expected:
            raise Guard("runtime does not match selected revision")
        self.private = Path(tempfile.mkdtemp(prefix="defra-native-consumer-", dir=temporary))
        self.summary = temporary / "native-consumer-summary.json"
        self.env = clean_environment(os.environ)
        self.cache_dir = cache_dir
        self.target = self.private / "target"
        self.env["CARGO_TARGET_DIR"] = str(self.target)
        self.env.update(VERA_E2E_DIR=str(self.private / "vera-state"), VERA_E2E_KEEP="1", DEFRA_E2E_KEEP="1")
        self.records, self.binaries = [], {}
        self.save()

    def runtime_identity(self):
        return {"version": 1, "source": self.sources["vera"], "rust": "1.100.0",
                "profile": "release", "driver_sha256": digest(Path(__file__))}

    def restore_runtime(self):
        if self.cache_dir is None:
            return False
        directory = self.cache_dir / "vera-runtime"
        manifest = directory / "manifest.json"
        if not manifest.is_file():
            return False
        record = json.loads(manifest.read_text())
        if {k: v for k, v in record.items() if k != "sha256"} != self.runtime_identity():
            return False
        binary = directory / "verad"
        if binary.is_symlink() or not binary.is_file() or digest(binary) != record["sha256"]:
            raise Guard("cached Vera runtime checksum differs")
        shutil.copy2(binary, self.private / "verad")
        self.binaries["verad"] = {"sha256": record["sha256"]}
        self.env["VERAD_BINARY"] = str(self.private / "verad")
        self.records.append({"phase": "restore-vera", "exit_code": 0})
        self.save()
        return True

    def cache_runtime(self):
        if self.cache_dir is None:
            return
        directory = self.cache_dir / "vera-runtime"
        directory.mkdir(parents=True, exist_ok=True)
        shutil.copy2(self.private / "verad", directory / "verad")
        (directory / "manifest.json").write_text(json.dumps({**self.runtime_identity(),
            "sha256": self.binaries["verad"]["sha256"]}, indent=2) + "\n")


    def guard(self):
        if self.sources != {"defra": source(self.root), "vera": source(self.vera)}:
            raise Guard("source changed during qualification")
        for name, item in self.binaries.items():
            if digest(self.private / name) != item["sha256"]:
                raise Guard("staged executable changed")

    def save(self):
        public = [public_phase(record) for record in self.records]
        provenance = {"sources": self.sources, "sdk_revision": self.sdk_revision, "profile": self.profile}
        self.summary.write_text(json.dumps({**provenance, "phases": public}, indent=2) + "\n")
        (self.private / "manifest.json").write_text(json.dumps({**provenance, "binaries": self.binaries,
                                                              "phases": self.records}, indent=2) + "\n")

    def run(self, phase, args, cwd=None):
        self.guard()
        log = self.private / (phase + ".log")
        record = {"phase": phase, "command": args, "exit_code": None}
        self.records.append(record)
        self.save()
        started = time.monotonic()
        with log.open("x") as stream:
            child = subprocess.Popen(args, cwd=cwd or self.root, env=self.env, stdout=stream,
                                     stderr=subprocess.STDOUT, start_new_session=True)
            try:
                record["exit_code"] = child.wait()
            finally:
                # Signal only this phase's group, including children left by a failed test.
                stop_group(child)
                record["seconds"] = round(time.monotonic() - started, 3)
                self.save()
        if record["exit_code"] != 0:
            site = panic_site(log)
            if site is not None:
                record["panic_site"] = site
            self.save()
        print(json.dumps(public_phase(record)), flush=True)
        if record["exit_code"] != 0:
            raise RuntimeError("qualification phase failed")
        self.guard()
        return log

    def stage(self, log, target_name, name):
        path = artifact(log, target_name, self.target)
        shutil.copy2(path, self.private / name)
        self.binaries[name] = {"sha256": digest(self.private / name)}
        self.save()
        return str(self.private / name)

    def test(self, phase, binary, selectors, expected):
        log = self.run(phase, [binary, *selectors, "--test-threads=1"], cwd=self.private)
        self.records[-1]["passed"] = passed_tests(log, expected)
        self.save()


def qualify(runner):
    # Locked metadata downloads the exact host dependencies before frozen compilation.
    fetch = CARGO + ["metadata", "--locked", "--format-version=1", "--filter-platform=x86_64-unknown-linux-gnu"]
    if not runner.restore_runtime():
        runner.run("fetch-vera", fetch, runner.vera)
        log = runner.run("build-vera", CARGO + ["build", *BUILD, "-p", "verad", "--bin", "verad", "--message-format=json"], runner.vera)
        runner.env["VERAD_BINARY"] = runner.stage(log, "verad", "verad")
        runner.cache_runtime()
        # Only this driver-created temporary target is removed. Defra's cache is separate.
        shutil.rmtree(runner.target)
    if runner.cache_dir is not None:
        runner.target = runner.cache_dir / "defra-target"
        runner.env["CARGO_TARGET_DIR"] = str(runner.target)
    runner.run("fetch-defra", fetch)
    build = ["--profile", runner.profile, "--frozen"]
    log = runner.run("build-defra", CARGO + ["build", *build, "-p", "cli", "--bin", "defradb", "--features", "vera", "--message-format=json"])
    runner.env["DEFRA_RUST_BINARY"] = runner.stage(log, "defradb", "defradb")
    runner.env["DEFRA_VERA_BINARY"] = runner.env["DEFRA_RUST_BINARY"]
    log = runner.run("compile-provider", CARGO + ["test", *build, "-p", "vera", "--lib", "--no-run", "--message-format=json"])
    provider = runner.stage(log, "vera", "provider-tests")
    log = runner.run("compile-native", CARGO + ["test", *build, "-p", "integration-test", "--test", "vera", "--no-run", "--message-format=json"])
    native = runner.stage(log, "vera", "native-tests")
    runner.test("provider-units", provider, ["vera_rs::"], UNIT_TESTS)
    for phase, selector in LIVE_CASES:
        runner.test(phase, native, [selector, "--exact"], [selector])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vera-ref", action="store_true")
    parser.add_argument("--vera", type=Path)
    parser.add_argument("--cache-dir", type=Path, help="Runner-local cache for compiled dependencies and pinned Vera")
    parser.add_argument("--runtime-ref", type=runtime_revision,
                        help="Vera runtime commit; defaults to the native SDK revision")
    parser.add_argument("--profile", choices=PROFILES, default="release",
                        help="Cargo profile for the defradb side; verad is always built with --release")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    if args.vera_ref:
        sdk = revision(root)
        print(args.runtime_ref if args.runtime_ref is not None else sdk)
        return
    if args.vera is None or not os.environ.get("RUNNER_TEMP"):
        parser.error("--vera and RUNNER_TEMP are required")
    os.umask(0o077)
    signal.signal(signal.SIGTERM, interrupted)
    runner = Runner(root, args.vera.resolve(), Path(os.environ["RUNNER_TEMP"]).resolve(), args.runtime_ref,
                    args.cache_dir.resolve() if args.cache_dir else None, args.profile)
    try:
        qualify(runner)
        runner.records.append({"phase": "qualification", "exit_code": 0, "passed": len(UNIT_TESTS) + len(LIVE_CASES)})
        runner.save()
    except BaseException as error:
        (runner.private / "failure.txt").write_text(repr(error) + "\n")
        runner.records.append({"phase": "qualification", "exit_code": 1, **guard_failure(error)})
        runner.save()
        print('{"phase":"qualification","exit_code":1}', flush=True)
        raise SystemExit(1) from None


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError):
        print('{"phase":"preflight","exit_code":1}', flush=True)
        raise SystemExit(1) from None
