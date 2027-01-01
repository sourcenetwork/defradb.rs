use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage, datastore, db";

const CASES: &str = concat!(
    "crates/engine/storage/tests/integration/abort_callbacks.rs a_commit_cut_anywhere_runs_its_abort_callback_unless_it_landed, a_failing_commit_cut_anywhere_runs_its_abort_callback_once, an_attempt_the_store_refuses_to_take_back_runs_its_abort_callback; ",
    "crates/engine/storage/src/backends/regolith/abort_watch.rs an_owner_dropped_before_a_commit_fails_leaves_its_callbacks_to_run, an_owner_dropped_before_a_commit_lands_runs_no_abort_callback, an_owner_dropped_after_the_outcome_acts_on_it; ",
    "crates/engine/storage/src/corekv/callbacks/tests.rs a_dropped_registry_runs_only_its_abort_callbacks, a_commit_forgets_its_abort_callbacks, a_run_dropped_half_way_still_finishes_every_callback, a_panicking_async_abort_callback_does_not_stop_the_ones_behind_it, a_panic_that_ends_a_transaction_runs_every_abort_callback, an_abort_callback_that_panics_unwinds_once_the_others_ran; ",
    "crates/engine/datastore/src/transact.rs a_body_that_fails_runs_the_transactions_own_abort_callbacks, a_body_that_is_dropped_runs_the_transactions_own_abort_callbacks, a_transaction_the_engine_cannot_take_back_runs_its_abort_callbacks, a_body_that_commits_runs_no_abort_callback; ",
    "crates/database/db/tests/txn/abort_callbacks.rs an_abort_callback_runs_when_the_attempt_fails, an_abort_callback_runs_when_the_attempt_is_dropped, an_abort_callback_does_not_run_when_the_attempt_commits",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Transaction abort callbacks",
        name: "INV_NeverAfterCommit / INV_NoneLost / INV_Once / LIVE_AllRun — a transaction that ends without committing runs each of its abort callbacks once, whatever ends it, its owner dropped mid-commit or while it awaits them included; one that commits runs none",
        axis: Tla,
        anchor: "crates/engine/storage/src/corekv/callbacks.rs TxnCallbacks, Aborted; crates/engine/storage/src/backends/regolith/abort_watch.rs AbortWatch; crates/engine/datastore/src/txn.rs BasicTxn, AttemptScopedTxn",
        model_ref: "MC_TxnAbortCallbacks_{Green,Red_RegistryForgets,Red_RunsUndecided,Red_ForgetsUndecided,Red_DropsRest,Red_StartsOver,Red_RunsOnCommit}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Transaction abort callbacks",
        name: "full_run_is_async_then_sync / cut_run_runs_all / cut_run_keeps_each_kind_order / forget_runs_nothing / hand_to_keeps_the_order",
        axis: Lean,
        anchor: "crates/engine/storage/src/corekv/callbacks.rs Aborted",
        model_ref: "TxnAbortCallbacks (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
