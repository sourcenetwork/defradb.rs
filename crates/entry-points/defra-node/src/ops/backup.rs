//! Backups as the caller `context` names: a block backup export and import,
//! and Go's `PrintDump` of the store.

use defra_core::RequestContext;

use super::handle::NodeOps;
use crate::Result;

impl NodeOps {
    /// [`crate::Node::export_backup`] as `context` names, with no default
    /// caller, handed back once it may go on. The export runs as its own task
    /// on the pool; the stream is awaited where the caller awaits it, so a
    /// caller that drops this call drops the stream and the export stops at
    /// its next document.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn export_backup(
        &self,
        context: RequestContext,
        options: db::backup::ExportOptions,
    ) -> Result<db::backup::BackupStream> {
        db::backup::export_backup_as(&context, &self.database, options)
            .await
            .map_err(crate::Error::Backup)
    }

    /// [`crate::Node::import_backup`] as `context` names, with no default
    /// caller, prepared: the caller runs it where it tracks its requests,
    /// then waits for the upload.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn prepare_import(
        &self,
        context: &RequestContext,
    ) -> (db::backup::PendingImport, db::backup::ImportRun) {
        db::backup::prepare_import(context, &self.database)
    }

    /// [`crate::Node::print_dump`] for `context`'s caller, checked before the
    /// store is read.
    pub(crate) async fn print_dump_as(&self, context: RequestContext) -> Result<Vec<String>> {
        let database = self.database.clone();
        self.on_pool(move || async move {
            database
                .check_node_access_as(&context, acp::nac::NodePermission::DocumentRead)
                .await?;
            database.print_dump().await.map_err(crate::Error::Backup)
        })
        .await
    }
}
