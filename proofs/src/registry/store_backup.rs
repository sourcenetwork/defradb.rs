use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage, db, cli (#4111)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // #4111: creates and purges on one node take turns, and each holds
        // the backup directory's lock, so a purge never deletes a file a
        // create has copied and not yet listed, and a request on the node is
        // refused only by another process.
        family: "Store backup",
        name: "INV_ListedBackupsWhole / INV_NodeRequestsTakeTurns: every listed store backup's files are in the backup directory; a create or purge on the node waits for the one before it and is refused only by another process",
        axis: Tla,
        anchor: "crates/engine/storage/src/backends/regolith/backups.rs StoreBackups::turn, StoreBackups::create, StoreBackups::purge, hold_directory, create_in",
        model_ref: "MC_StoreBackup_{Green,Red_NoLock,Red_NoTurn}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/backends/regolith/backups_tests.rs a_backup_holds_every_acknowledged_write_and_restores_into_an_empty_directory, a_backup_directory_another_process_holds_refuses_a_create_and_a_purge, creates_and_purges_on_one_node_take_turns; tools/integration-test/tests/testo/backup/store.rs a_store_backup_restored_offline_answers_the_same_queries, a_purge_keeps_only_the_newest_store_backups",
    },
    Property {
        // #4111: a restore holds the backup directory's lock for its whole
        // run, so a purge never deletes a table of the backup it copies.
        family: "Store backup",
        name: "INV_RestoreReadsWhole: a restore finds every table of the backup it restores; a create or purge meanwhile is refused",
        axis: Tla,
        anchor: "crates/engine/storage/src/backends/regolith/backups.rs restore_holding, hold_directory",
        model_ref: "MC_StoreBackup_{Green,Red_RestoreUnlockedBackups}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/backends/regolith/backups_tests.rs a_restore_part_way_holds_its_directories_and_marks_the_store_directory, a_restore_from_a_backup_directory_a_purge_holds_is_refused",
    },
    Property {
        // #4111: a restore looks at its store directory, takes its lock and
        // looks again under it, and marks it until the store is whole; a
        // node refuses to open a marked store directory; a failed restore
        // removes what it wrote before its mark, keeps a mark it found, and
        // removes nothing once its mark is gone. So a crash leaves no half
        // store a node opens, no restore writes into a store a node has open
        // or over one made after its first look, and a failure leaves the
        // mark as it found it.
        family: "Store backup",
        name: "INV_RestoreNeverUnderNode / INV_RestoreKeepsStores / INV_NodeNeverSeesHalfRestore / INV_FailedRestoreLeavesItAsFound: an offline restore never writes into a store a node has open, nor clears or writes over a whole store it did not write, no node opens a store a restore has only half written, even after a crash or a failed restore's removal, and a failed restore leaves the store directory marked exactly when it found it marked",
        axis: Tla,
        anchor: "crates/engine/storage/src/backends/regolith/backups.rs restore_holding, vacant, vacancy, take_store_directory, mark, unmark, undo, refuse_restoring, refused_open, refuse_cut_short; crates/engine/storage/src/backends/regolith/rewrite/mod.rs open; crates/entry-points/cli/src/commands/storage.rs StorageArgs::restore",
        model_ref: "MC_StoreBackup_{Green,Red_NoMarkerCheck,Red_UnmarkFirst,Red_NoStoreLock,Red_NoRecheck,Red_DropsFoundMark,Red_UndoWhole}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/backends/regolith/backups_tests.rs a_restore_refuses_a_store_in_use_a_store_at_rest_and_a_directory_not_empty, a_restore_part_way_holds_its_directories_and_marks_the_store_directory, a_store_does_not_open_where_a_restore_was_cut_short, the_next_restore_clears_what_a_restore_cut_short_left, a_store_made_between_the_look_and_the_lock_is_refused_and_kept, a_restore_does_not_clear_a_store_finished_after_its_look, a_failed_restore_keeps_the_lock_file_a_node_may_have_opened, a_failed_restore_into_a_directory_a_restore_cut_short_stays_marked, a_restore_whose_mark_will_not_go_keeps_the_whole_store, an_open_a_restore_overtook_reports_the_restore; tools/integration-test/tests/testo/backup/store.rs a_restore_into_a_running_nodes_store_is_refused, a_restore_into_a_stopped_nodes_store_is_refused, a_node_refuses_a_store_a_restore_was_cut_short_in_until_it_runs_again",
    },
    Property {
        // #4111: what a restore's look lets through, what clearing and a
        // failed restore's undo leave in the store directory, and that
        // clearing never reaches a backup directory the restore checked was
        // not inside the store directory.
        family: "Store backup",
        name: "StoreRestore.a_store_is_refused / an_empty_look_found_only_the_lock / undo_keeps_the_lock / undo_keeps_a_found_mark / undo_drops_its_own_mark / undo_leaves_only_the_lock / clearing_never_reaches_a_backup_apart / clearing_reaches_a_backup_inside / the_restore_writes_outside_the_backups / a_store_inside_the_backups_is_written_among_them",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/backups.rs vacancy, clear, undo, apart, restore_holding",
        model_ref: "StoreRestore (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/backends/regolith/backups_tests.rs a_restore_refuses_a_store_in_use_a_store_at_rest_and_a_directory_not_empty, the_next_restore_clears_what_a_restore_cut_short_left, a_failed_restore_keeps_the_lock_file_a_node_may_have_opened, a_failed_restore_into_a_directory_a_restore_cut_short_stays_marked, a_restore_whose_directories_overlap_is_refused_and_keeps_the_backups",
    },
];
