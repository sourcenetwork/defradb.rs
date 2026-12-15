use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, defra-node, http, ffi, cli (#2321, #4113)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // #2321, #4113: every way in exports through the core, which checks the
    // `backup-export` node permission with node access control on, and
    // development mode with it off, before it reads anything.
    family: "Backup export access",
    name: "INV_NoReadWithoutPermission / INV_NoReadOutOfDevelopment / INV_ServedWhenAllowed / INV_SameAnswer: with node access control on an export reads only for a caller with backup-export, in either mode; with it off only in development mode; the same on every edge",
    axis: Tla,
    anchor: "crates/database/db/src/backup/car_export/run.rs authorize; crates/entry-points/defra-node/src/ops/backup.rs NodeOps::export_backup; crates/database/db/src/client/db_client.rs DbClient::export_backup; crates/entry-points/ffi/src/backup/export.rs defra_backup_export; crates/surfaces/http/src/handlers/backup.rs export",
    model_ref: "MC_BackupExportAccess_{Green,Red_NoCoreCheck,Red_FfiCopy,Red_NoDevelopmentCheck,Red_DevelopmentUnderNac}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/entry-points/ffi/src/backup/tests.rs node_access_control_refuses_an_export_to_a_stranger; tools/integration-test/tests/testo/backup/node_access.rs an_export_by_the_node_owner_holds_the_documents, an_export_by_another_identity_is_not_authorized, an_export_with_no_identity_is_not_authorized; tools/integration-test/tests/testo/node/development.rs a_node_out_of_development_mode_refuses_a_backup_export, a_node_with_node_access_control_exports_by_permission_out_of_development_mode",
}];
