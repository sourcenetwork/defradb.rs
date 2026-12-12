//! Backups as the caller `context` names: a block backup export, the JSON
//! import Go's `BasicImport` does, and Go's `PrintDump` of the store.

use db::backup::{DbJob, ImportHost};
use defra_core::thread_bounds::MaybeBoxFuture;
use defra_core::RequestContext;
use identity::Did;
use query::{QueryRequest, QueryResponse};

use super::handle::NodeOps;
use super::request::{acting_identity, request_in};
use crate::request_path::OwnedRequestPath;
use crate::{Admit, Node, Result};

#[cfg(test)]
#[path = "backup_tests.rs"]
mod tests;

/// This node's request path for an import's writes, each continuing the
/// import's own admitted request. It owns what it needs, so the import's
/// task outlives its caller's borrow of the node.
pub(crate) struct NodeHost {
    path: OwnedRequestPath,
    ops: NodeOps,
    context: RequestContext,
    identity: Option<Did>,
}

impl NodeHost {
    pub(crate) fn new(node: &Node, context: RequestContext) -> Result<Self> {
        Ok(Self {
            path: node.owned_request_path(),
            ops: node.ops(),
            identity: acting_identity(&context)?,
            context,
        })
    }
}

impl ImportHost for NodeHost {
    fn run(&self, request: QueryRequest) -> MaybeBoxFuture<'_, QueryResponse> {
        let request = request_in(&self.context, self.identity.clone(), request);
        Box::pin(self.path.path().execute(request, None, Admit::Continuation))
    }

    fn on_db(&self, job: DbJob) -> MaybeBoxFuture<'_, db::Result<()>> {
        let ops = self.ops.clone();
        Box::pin(async move {
            ops.on_pool(move || async move { Ok(job().await) })
                .await
                .map_err(|error| db::Error::Other(error.to_string()))?
        })
    }
}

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

    /// [`crate::Node::import_backup`] as `context` names, with no default caller,
    /// every write sent through `host`. The driver runs where it is awaited;
    /// only `host` places work on the pool.
    pub(crate) async fn import_backup_with(
        &self,
        context: RequestContext,
        host: &dyn ImportHost,
        data: &str,
    ) -> Result<db::backup::ImportStats> {
        db::backup::import_database_as(&context, &self.database, host, data)
            .await
            .map_err(crate::Error::Backup)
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
