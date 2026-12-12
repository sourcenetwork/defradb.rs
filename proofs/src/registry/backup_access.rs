use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, defra-node, http, ffi, cli (#2321, #4113, #4114)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // #2321, #4113, #4114: every way in exports and imports through the
    // core, which checks the operation's own node permission with node
    // access control on, and development mode with it off, before it reads
    // a document or takes a byte of the file; an import checks again in
    // each write, so a permission revoked mid-run stops it.
    family: "Backup access",
    name: "INV_NoServeWithoutPermission / INV_NoServeOutOfDevelopment / INV_RefusedTakesNothing / INV_ServedWhenAllowed / INV_SameAnswer: with node access control on an export serves only a caller with backup-export and an import only one with backup-import, in either mode, and an import writes nothing once backup-import is revoked; with it off only in development mode; a refused import takes nothing; the same on every edge",
    axis: Tla,
    anchor: "crates/database/db/src/backup/access.rs authorize; crates/database/db/src/backup/car_export/run.rs export_in; crates/database/db/src/backup/car_import/run.rs allowed, allowed_in; crates/entry-points/defra-node/src/ops/backup.rs NodeOps::export_backup, NodeOps::prepare_import; crates/database/db/src/client/db_client.rs DbClient::export_backup, DbClient::import_backup; crates/entry-points/ffi/src/backup/export.rs defra_backup_export; crates/entry-points/ffi/src/backup/import.rs defra_backup_import; crates/surfaces/http/src/handlers/backup.rs export, import",
    model_ref: "MC_BackupAccess_{Green,Red_NoCoreCheck,Red_FfiCopy,Red_NoDevelopmentCheck,Red_DevelopmentUnderNac,Red_ImportAsksExport,Red_TakeBeforeCheck,Red_NoRecheck}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/entry-points/ffi/src/backup/tests.rs node_access_control_refuses_an_export_or_import_to_a_stranger; crates/entry-points/ffi/src/api/sized_tests.rs a_backup_import_runs_as_the_caller; tools/integration-test/tests/testo/backup/node_access.rs an_export_by_the_node_owner_holds_the_documents, an_export_by_another_identity_is_not_authorized, an_export_with_no_identity_is_not_authorized, an_import_by_another_identity_or_none_is_not_authorized, an_identity_imports_only_once_granted_backup_import, an_import_whose_permission_is_revoked_while_it_runs_stops; tools/integration-test/tests/testo/node/development.rs a_node_out_of_development_mode_refuses_a_backup_export, a_node_out_of_development_mode_refuses_a_backup_import, a_node_with_node_access_control_backs_up_by_permission_out_of_development_mode",
}];
