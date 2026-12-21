use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, defra-node, http, ffi, cli (#2321, #4113, #4114, #4111)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // #2321, #4113, #4114, #4111: every way in exports, imports and backs
    // the store up through the core, which checks the operation's own node
    // permission with node access control on, and development mode with it
    // off, before it reads a document, takes a byte of the file or touches
    // the backup directory; an import checks again in
    // each write, and a store backup's create or purge once it has the
    // node's turn, so a permission revoked mid-run stops it.
    family: "Backup access",
    name: "INV_NoServeWithoutPermission / INV_NoServeOutOfDevelopment / INV_RefusedTakesNothing / INV_ServedWhenAllowed / INV_SameAnswer: with node access control on an export serves only a caller with backup-export, an import only one with backup-import and a store backup only one with backup-store, in either mode, and an import writes nothing once backup-import is revoked, nor a store backup create or purge once backup-store is revoked while it waits for the node's turn (one checked and running finishes); with it off only in development mode; a refused import takes nothing; the same on every edge",
    axis: Tla,
    anchor: "crates/database/db/src/backup/access.rs authorize, allowed_in; crates/database/db/src/backup/car_export/run.rs export_in; crates/database/db/src/backup/car_import/run.rs allowed; crates/entry-points/defra-node/src/ops/backup.rs NodeOps::export_backup, NodeOps::prepare_import; crates/database/db/src/client/db_client.rs DbClient::export_backup, DbClient::import_backup; crates/entry-points/ffi/src/backup/export.rs defra_backup_export; crates/entry-points/ffi/src/backup/import.rs defra_backup_import; crates/surfaces/http/src/handlers/backup.rs export, import; crates/database/db/src/backup/store.rs allowed, create_store_backup_as, purge_store_backups_as; crates/engine/storage/src/backends/regolith/backups.rs StoreBackups::turn; crates/entry-points/defra-node/src/ops/backup.rs NodeOps::create_store_backup, NodeOps::list_store_backups, NodeOps::purge_store_backups; crates/entry-points/ffi/src/backup/store.rs defra_store_backup_create, defra_store_backup_list, defra_store_backup_purge; crates/surfaces/http/src/handlers/storage_backups.rs create, list, purge",
    model_ref: "MC_BackupAccess_{Green,Red_NoCoreCheck,Red_FfiCopy,Red_NoDevelopmentCheck,Red_DevelopmentUnderNac,Red_ImportAsksExport,Red_StoreAsksExport,Red_TakeBeforeCheck,Red_NoRecheck,Red_NoStoreRecheck}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/entry-points/ffi/src/backup/tests.rs node_access_control_refuses_an_export_or_import_to_a_stranger; crates/entry-points/ffi/src/api/sized_tests.rs a_backup_import_runs_as_the_caller; tools/integration-test/tests/testo/backup/node_access.rs an_export_by_the_node_owner_holds_the_documents, an_export_by_another_identity_is_not_authorized, an_export_with_no_identity_is_not_authorized, an_import_by_another_identity_or_none_is_not_authorized, an_identity_imports_only_once_granted_backup_import, an_import_whose_permission_is_revoked_while_it_runs_stops; tools/integration-test/tests/testo/node/development.rs a_node_out_of_development_mode_refuses_a_backup_export, a_node_out_of_development_mode_refuses_a_backup_import, a_node_with_node_access_control_backs_up_by_permission_out_of_development_mode; tools/integration-test/tests/testo/backup/store.rs store_backups_need_backup_store_under_node_access_control, a_node_out_of_development_mode_refuses_store_backups; crates/database/db/tests/access/store_backup_turn.rs a_purge_whose_permission_is_revoked_while_it_waits_for_its_turn_is_refused",
}];
