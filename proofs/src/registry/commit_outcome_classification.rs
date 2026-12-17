use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-core, storage, db, query, defra-node, http, cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Commit outcome classification",
        name: "INV_AbortedMeansNothingLanded / INV_CommittedMeansLanded / INV_RefusalIsAborted / INV_NoDoubleApply / INV_CommitAnswerIsKept",
        axis: Tla,
        anchor: "crates/engine/storage/src/backends/regolith/transaction.rs commit_failure refused_before_apply; crates/engine/storage/tests/integration/storage_full.rs latched; crates/engine/storage/src/corekv/errors.rs; crates/database/db/src/txn/owner/mod.rs; crates/database/db/src/txn/registry/lifecycle.rs commit_error commit_unavailable; crates/engine/query/src/txn/registry.rs WriteOutcome::of_commit WriteOutcome::to_commit_outcome; crates/entry-points/defra-node/src/lib.rs refused_transaction; crates/surfaces/http/src/error.rs HttpError::with_commit_outcome; crates/surfaces/http/src/server.rs commit bound; crates/surfaces/http/src/handlers/graphql/transactions.rs commit_error_response; crates/entry-points/cli/src/commands/client/http_client/mod.rs HttpClient::outcome_allows_retry HttpClient::extract_error HttpClient::send_error; crates/building-blocks/net/src/http/error.rs Error::from_client Error::is_connect",
        model_ref: "MC_CommitOutcome_{Green,Red_FailureAborted,Red_RetainAborted,Red_NotFoundAborted,Red_RefusalIndeterminate,Red_LostReplyAborted,Red_ResendAbortedOnly,Red_ResendCommit,Red_SentAfterApply,Red_UnmarkedAborted}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/txn/commit_outcome.rs a_store_refused_by_its_write_latch_reports_aborted an_autocommit_write_refused_by_the_write_latch_reports_aborted an_autocommit_graphql_write_refused_by_the_write_latch_exits_aborted an_injected_io_failure_at_commit_reports_indeterminate an_autocommit_write_that_fails_at_commit_carries_indeterminate a_commit_on_a_finished_transaction_reports_retained_status a_conflict_refusal_leaves_nothing_and_reports_aborted a_before_commit_refusal_leaves_nothing_and_reports_aborted an_indeterminate_commit_is_not_resent; tools/integration-test/tests/testo/txn/http_commit_bound.rs an_http_commit_past_its_bound_answers_unknown_and_lands; tools/integration-test/tests/testo/txn/write_outcome.rs a_refused_graphql_write_carries_aborted; crates/engine/storage/src/backends/regolith/transaction.rs only_a_commit_failure_that_may_have_landed_is_indeterminate; crates/engine/storage/tests/integration/storage_full.rs disk_full_and_latch_remain_typed_until_reopen_and_keep_committed_data; crates/database/db/src/txn/owner/tests.rs a_commit_that_may_have_landed_leaves_a_final_indeterminate_outcome; crates/entry-points/defra-node/src/lib.rs a_commit_task_that_ends_without_an_answer_is_indeterminate; crates/entry-points/cli/tests/integration/http_client_tests.rs a_write_is_resent_only_when_the_answer_says_aborted a_commit_with_no_readable_answer_is_sent_once_and_indeterminate a_request_that_commits_nothing_has_no_outcome a_commit_that_never_left_the_client_has_no_outcome a_committing_answer_cut_off_mid_body_is_indeterminate",
    },
    Property {
        family: "Commit outcome classification",
        name: "CommitOutcome.round_trip / wireStr_injective / exitCode_injective / committed_carries_no_outcome / landed_is_never_aborted / refusal_is_aborted / latch_is_aborted",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/commit_outcome.rs; crates/engine/query/src/txn/registry.rs WriteOutcome::of_commit WriteOutcome::to_commit_outcome WriteOutcome::as_str; crates/engine/storage/src/backends/regolith/transaction.rs commit_failure refused_before_apply; crates/engine/storage/tests/integration/storage_full.rs latched",
        model_ref: "CommitOutcome.lean",
        tiers: &[Contract],
        bound_by: "crates/engine/storage/src/backends/regolith/transaction.rs only_a_commit_failure_that_may_have_landed_is_indeterminate; crates/engine/storage/tests/integration/storage_full.rs disk_full_and_latch_remain_typed_until_reopen_and_keep_committed_data; crates/entry-points/cli/tests/integration/http_client_tests.rs a_commit_with_no_readable_answer_is_sent_once_and_indeterminate",
    },
];
