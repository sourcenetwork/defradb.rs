use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A store compacts one slice at a time, only while it has been quiet
        // for a whole idle period and only when it is due; each slice first
        // asks whether a write or the close came in, and a clean close
        // compacts until its deadline, checked before each slice, so the
        // model bounds the slices a close takes and not the wall time of one
        // slice already running; a slice job holds the store claim until it
        // ends, and a close waits for a held claim before compacting a due
        // store; a job's thread lets go of the engine before it gives its
        // slot back, so the directory of a closed store is free.
        family: "Store compaction",
        name: "INV_OneAtATime / INV_NoStartInBurst / INV_NoStartWhenClean / INV_YieldsToWrites / INV_StopsOnClose / INV_CloseBudget / INV_ClosesAfterCompaction / INV_JobHoldsClaim / INV_CloseTookSlice / INV_ClosedStoreIsFree",
        axis: Tla,
        anchor: "crates/engine/storage/src/backends/regolith/compaction/mod.rs RegolithStore::compact_in_slices, RegolithStore::run_off_worker, RegolithStore::compaction_due, CompactionWatch::until_free; crates/engine/storage/src/backends/regolith/store.rs RegolithStore::close; crates/database/db/src/database/compaction.rs DB::start_compaction_task, DB::compact_while_idle, DB::compact_on_close, DB::compact_within; crates/database/db/src/database/mod.rs DB::close_with",
        model_ref: "MC_StoreCompaction_{Green,Green_Wide,Red_NoSingleFlight,Red_StartInBurst,Red_StartWhenClean,Red_SliceAfterWrite,Red_SliceAfterClose,Red_UnboundedClose,Red_CloseUnderCompaction,Red_CloseSkipsClaimed,Red_ClaimFreedWhileJobRuns,Red_SlotBeforeHandle}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/node/store_compaction.rs a_node_that_keeps_writing_is_not_compacted, a_clean_close_compacts_the_store_within_its_budget, a_close_leaves_a_compact_store_alone, a_node_shut_down_to_wipe_its_store_does_not_compact_it, a_close_whose_budget_runs_out_reports_an_interrupted_compaction; crates/engine/storage/src/backends/regolith/compaction/mod.rs a_second_compaction_while_one_runs_does_nothing, a_resume_that_declines_stops_between_slices_and_keeps_the_data, a_compaction_dropped_mid_job_keeps_the_store_claimed_until_the_job_ends, closing_waits_for_the_job_a_dropped_compaction_left_running, a_closed_store_opens_again_while_a_compaction_thread_is_still_there, a_compaction_thread_lets_go_of_the_engine_before_its_slot, a_store_compacted_and_closed_opens_again_at_once_round_after_round, a_job_that_panics_leaves_the_store_to_compact_close_and_open_again, writes_that_land_while_a_compaction_runs_leave_the_store_due; crates/database/db/src/database/close_tests.rs a_budget_that_runs_out_ends_the_close_compaction_at_its_first_slice, a_close_that_comes_while_another_compacts_waits_for_it, the_idle_job_ends_when_the_database_closes, a_write_after_the_last_look_stops_the_idle_compaction, a_close_stops_the_idle_compaction_before_its_next_slice, close_without_compaction_compacts_nothing, close_leaves_a_compact_store_alone, a_close_compacts_once_a_running_compaction_releases_its_claim, a_failed_close_retried_reaches_the_store_close",
    },
    Property {
        // The slices tile the keyspace: every key is in exactly one slice, so
        // none is skipped and none is compacted twice, however the slices were
        // cut or merged.
        family: "Store compaction",
        name: "StoreCompactionSlices.tile_exactly_once / merge_neighbours_exactly_once / splice_ascending / halving_ascending",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/compaction/slices.rs plan, Slice, cut_between",
        model_ref: "StoreCompactionSlices (lake build)",
        tiers: &[Behavioral],
        bound_by: "crates/engine/storage/src/backends/regolith/compaction/slices.rs slices_tile_the_keyspace_and_each_holds_about_the_target, keys_that_are_prefixes_of_each_other_belong_to_a_slice, one_big_family_under_a_long_common_prefix_is_cut_inside_it, a_cut_is_strictly_between_the_keys_it_parts; crates/engine/storage/src/backends/regolith/compaction/mod.rs a_store_of_one_big_family_is_cut_inside_it_and_compacted_slice_by_slice",
    },
];
