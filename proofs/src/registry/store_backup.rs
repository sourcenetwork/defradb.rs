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
        anchor: "crates/engine/storage/src/backends/regolith/backups.rs StoreBackups::create, StoreBackups::purge, hold_directory, create_in",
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
        // #4111: a restore holds its store directory's lock and marks it
        // until the store is whole, and a node refuses to open a marked
        // store directory, so a crash leaves no half store a node opens, and
        // no restore writes into a store a node has open.
        family: "Store backup",
        name: "INV_RestoreNeverUnderNode / INV_NodeNeverSeesHalfRestore: an offline restore never writes into a store a node has open, and no node opens a store a restore has only half written, even after a crash",
        axis: Tla,
        anchor: "crates/engine/storage/src/backends/regolith/backups.rs restore_holding, vacant, take_store_directory, mark, unmark, undo, refuse_restoring, refuse_cut_short; crates/engine/storage/src/backends/regolith/rewrite/mod.rs open; crates/entry-points/cli/src/commands/storage.rs StorageArgs::restore",
        model_ref: "MC_StoreBackup_{Green,Red_NoMarkerCheck}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/backends/regolith/backups_tests.rs a_restore_refuses_a_store_in_use_a_store_at_rest_and_a_directory_not_empty, a_restore_part_way_holds_its_directories_and_marks_the_store_directory, a_store_does_not_open_where_a_restore_was_cut_short, the_next_restore_clears_what_a_restore_cut_short_left; tools/integration-test/tests/testo/backup/store.rs a_restore_into_a_running_nodes_store_is_refused, a_restore_into_a_stopped_nodes_store_is_refused",
    },
];
