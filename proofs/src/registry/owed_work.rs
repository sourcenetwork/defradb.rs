use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db (owed work, and the deferred index kind that runs on it)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Every write that owes a target asks for its drain; the task keeps a
        // failed target for its retry and the sweep, and the sweep runs on a
        // fixed deadline that requests cannot push back.
        family: "Owed work",
        name: "INV_OwedKept / PROP_QuietSettles: work a target owes is always asked for or being done, and settles under steady traffic",
        axis: Tla,
        anchor: "crates/database/db/src/owed/pass.rs pass; crates/database/db/src/owed/task.rs Drain::next_wake, Drain::serve, Drain::settle; crates/database/db/src/owed/start.rs DB::start_owed_work, Lane::run",
        model_ref: "MC_OwedWork_{Green,Green_Live,Green_RetryOnly,Red_NoBackoff,Red_StopAtFailure,Red_DropFailed,Red_NoRequeue,Red_SilentPurge,Red_RearmSweep,Red_NoSweep,Red_RequestFirst,Red_RequestBeforeRetry,Red_SharedNote}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/index/deferred_task.rs a_commit_is_drained_with_no_call_to_drain, a_failing_first_index_does_not_hold_up_the_second, a_purge_is_drained_with_no_call_to_drain, the_sweep_runs_while_requests_keep_coming",
    },
    Property {
        // Each target that waits on the network has a lane of its own. The
        // router hands it what it is asked, and turns share a few slots.
        family: "Owed work",
        name: "INV_OwedKept / INV_Bounded / INV_OwnRequests / PROP_Drained: a target whose remote hangs holds up no other, no request is lost and the slots are never overrun",
        axis: Tla,
        anchor: "crates/database/db/src/owed/crowd.rs Router::run, Router::route, Router::ended, Only::turn; crates/database/db/src/owed/lanes.rs Crowd::hand_over, Crowd::end; crates/database/db/src/owed/start.rs Lane::run",
        model_ref: "MC_OwedLanes_{Green,Green_Breaks,Red_OneLane,Red_SlowTakeAll,Red_MarksAtStart,Red_NoCap,Red_NoReroute,Red_TakesAny}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/owed/tests/lanes.rs a_lane_takes_and_forgets_nothing_of_another_lane, a_target_that_hangs_holds_up_no_other, hanging_targets_leave_slots_for_the_others, a_request_for_a_target_that_comes_back_is_not_lost",
    },
    Property {
        // A batch asks for each target's drain once per attempt, not once
        // per item it owes.
        family: "Owed work",
        name: "INV_OneAsk: an attempt registers one drain callback per target it owes",
        axis: Tla,
        anchor: "crates/database/db/src/owed/note.rs owe, Asks; crates/database/db/src/index/manager/deferred.rs IndexManager::owe",
        model_ref: "MC_OwedWork_{Green,Red_AskPerDoc}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/index/deferred/requests.rs a_batch_registers_one_drain_callback_however_many_documents_it_owes, an_attempt_after_an_aborted_one_still_asks",
    },
    Property {
        // A failed target is left to its backoff: plain requests do not run
        // it again, and a due retry is served before stored requests.
        family: "Owed work",
        name: "INV_FailedWaits: a failed target is tried again only by its retry or the sweep",
        axis: Tla,
        anchor: "crates/database/db/src/owed/health.rs Health::backing_off, Health::arm, Health::fired; crates/database/db/src/owed/pass.rs pass",
        model_ref: "MC_OwedWork_{Green,Red_RequestRetriesFailed}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/index/deferred.rs the_task_leaves_a_document_that_fails_to_migrate_to_the_sweep; crates/database/db/tests/index/deferred_task.rs a_failing_index_shows_in_the_status_and_its_retry_drains_it",
    },
    Property {
        // Status counts the requests, the targets a running pass took and the
        // failing targets, so asked-for work never drops out of it.
        family: "Owed work",
        name: "INV_StatusCovers: the status counts every target that owes asked-for work",
        axis: Tla,
        anchor: "crates/database/db/src/owed/status.rs status, Board; crates/database/db/src/owed/pass.rs pass",
        model_ref: "MC_OwedWork_{Green,Red_StatusForgetsPass}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/owed/tests.rs status_counts_asked_draining_and_failing_targets_per_kind, a_target_named_twice_waits_once",
    },
    Property {
        // The status is read from the requests and the board while the task
        // moves targets between them, one step at a time.
        family: "Owed work",
        name: "INV_Somewhere / INV_NoFalseCalm: a target that owes asked-for work is in the requests or on the board, and no status read misses it in both",
        axis: Tla,
        anchor: "crates/database/db/src/owed/requests.rs Requests::take; crates/database/db/src/owed/status.rs Board::with, status; crates/database/db/src/owed/pass.rs pass",
        model_ref: "MC_OwedStatus_{Green,Red_TakeFirst,Red_ReadOnce}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/owed/tests/handover.rs a_taken_request_waits_at_every_step_of_the_take, a_read_that_met_a_take_starts_again, a_read_that_met_a_requeue_starts_again",
    },
    Property {
        // Requests move between the router and the lanes one step at a time,
        // and the status is read from both. A read that met a handover counts
        // its target, one that met a return starts again.
        family: "Owed work",
        name: "INV_Somewhere / INV_NoFalseCalm / INV_FewRestarts: a target that owes asked-for work is with the router or in its lane, no status read misses it in both, and only a returned request makes a read start again",
        axis: Tla,
        anchor: "crates/database/db/src/owed/lanes.rs Crowd::hand_over, Crowd::give, Crowd::end, Crowd::give_back, Crowd::status, Crowd::settled; crates/database/db/src/owed/crowd.rs Router::route, Router::ended",
        model_ref: "MC_OwedHandover_{Green,Red_TakeFirst,Red_OpenUnasked,Red_RouterLists,Red_TwoTasks,Red_RemoveFirst,Red_IgnoreNumbers,Red_NumberEarly,Red_StampLate,Red_NoteLate,Red_RouterFirst,Red_TrustReturn,Red_MarkLate,Red_RestartOnMove}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/owed/tests/crowd.rs a_request_waits_at_every_step_of_its_handover, a_request_waits_at_every_step_of_its_return, a_request_that_meets_a_return_goes_back_with_it, a_read_that_met_a_new_lane_counts_its_target_at_once, a_read_that_met_handovers_counts_their_target_at_once, a_read_that_met_a_turn_and_a_new_request_finds_one_of_them, a_read_that_met_a_return_starts_again, a_read_that_met_a_return_before_its_lane_is_gone_starts_again, a_handover_is_numbered_once_the_lane_has_it_and_before_the_router_drops_it; crates/database/db/src/owed/tests/lanes.rs a_target_waits_while_its_lane_opens, a_request_for_a_target_that_comes_back_as_its_lane_opens_is_not_lost",
    },
    Property {
        // After each turn the task remembers exactly the failing items that
        // are still owed, and nothing of a target that was dropped.
        family: "Owed work",
        name: "INV_MovedForgotten / INV_EmptyForgotten / INV_DroppedForgotten / INV_StuckRemembered / INV_ShownOwed: done items and dropped targets are forgotten and not shown as owed, failing items still owed are kept",
        axis: Tla,
        anchor: "crates/database/db/src/owed/turn.rs turn, TurnReport; crates/database/db/src/owed/health.rs Health::turned, Health::forget_absent, Health::view; crates/database/db/src/owed/pass.rs pass",
        model_ref: "MC_OwedHealth_{Green,Red_LoseMoved,Red_IgnoreEmpty,Red_KeepDropped,Red_ClearOnBreak,Red_CountPlanned}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/owed/tests/passes.rs an_item_done_before_a_later_page_breaks_is_not_failing, a_broken_turn_keeps_only_the_items_still_owed, an_empty_log_leaves_no_item_failing, a_turn_whose_last_page_empties_the_log_shows_no_entry_owed, a_turn_with_more_to_do_shows_the_items_it_left_failing, a_target_dropped_while_failing_is_forgotten",
    },
    Property {
        // The same memory, as a function of what one turn reported.
        family: "Owed work",
        name: "OwedHealth.moved_forgotten / failing_remembered / untouched_kept / only_failures / emptied_forgets / all_moved_shows_none / shown_le / absent_forgotten / listed_kept",
        axis: Lean,
        anchor: "crates/database/db/src/owed/health.rs Health::turned, Health::forget_absent, Health::view",
        model_ref: "OwedHealth (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A page is planned on a snapshot, prepared outside any transaction
        // and applied in one that may run again on what was prepared.
        family: "Owed work",
        name: "INV_NoLostWork / INV_FetchOutside / INV_OneFetch: no owed entry is dropped, remote inputs are fetched once and never inside a transaction",
        axis: Tla,
        anchor: "crates/database/db/src/owed/page.rs run_page; crates/database/db/src/owed/kind.rs Kind; crates/database/db/src/index/deferred/drain.rs plan, apply",
        model_ref: "MC_OwedPage_{Green,Red_TruncateAll,Red_FetchInside,Red_Refetch}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The wait before a failing target's retry is capped by the sweep
        // interval, grows with failures and is jittered within half to all.
        family: "Owed work",
        name: "OwedBackoff.full_le_cap / full_mono / full_one / pause_le / half_le_pause / delay_le_cap",
        axis: Lean,
        anchor: "crates/database/db/src/owed/backoff.rs full, delay, FIRST",
        model_ref: "OwedBackoff (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The drain reads the item an entry holds and the position its key
        // ends in; both must read back as written.
        family: "Owed work",
        name: "OwedNote.item_itemBytes / item_wrong_length / itemBytes_injective / position_digits",
        axis: Lean,
        anchor: "crates/database/db/src/owed/log.rs item_bytes, item, position",
        model_ref: "OwedNote (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
