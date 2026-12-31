//! Backups as the caller `context` names, outside any transaction, and the
//! store dump.

use defra_core::RequestContext;

use super::NodeCore;
use crate::Result;

impl NodeCore<'_> {
    /// A block backup of `options.collections` (every collection when
    /// empty), exported as `context`'s identity.
    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    pub(crate) async fn export_backup(
        &self,
        context: &RequestContext,
        options: db::backup::ExportOptions,
    ) -> Result<db::backup::BackupStream> {
        self.node
            .ops()
            .export_backup(self.node.admitted_caller(context)?, options)
            .await
    }

    /// A block backup import as `context`'s identity, handed back once it is
    /// allowed: the caller pushes the file into the upload and finishes it.
    /// The import is a task of the node's request scope, as a request is:
    /// refused once shutdown stops admitting, and drained by shutdown once
    /// begun. It reads the file on the database's pool, and stops where it
    /// is if its caller drops the upload.
    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    pub(crate) async fn import_backup(
        &self,
        context: &RequestContext,
    ) -> Result<db::backup::BackupUpload> {
        let context = self.node.admitted_caller(context)?;
        let (pending, run) = self.node.ops().prepare_import(&context);
        match self
            .node
            .state()
            .network
            .as_ref()
            .map(crate::network::NodeEdge::requests)
        {
            // Dropping the task leaves the import running in the scope.
            Some(requests) => drop(
                requests
                    .try_spawn(run.run())
                    .map_err(|_| edge::EdgeError::Closed)?,
            ),
            None => run.detach(),
        }
        pending.ready().await.map_err(crate::Error::Backup)
    }

    /// A backup of the node's whole store into its backup directory, as
    /// `context`'s identity.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn create_store_backup(
        &self,
        context: &RequestContext,
    ) -> Result<db::backup::ListedStoreBackup> {
        let context = self.node.admitted_caller(context)?;
        self.node.ops().create_store_backup(context).await
    }

    /// Every backup in the node's backup directory, as `context`'s identity.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn list_store_backups(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<db::backup::ListedStoreBackup>> {
        let context = self.node.admitted_caller(context)?;
        self.node.ops().list_store_backups(context).await
    }

    /// Deletes every backup in the node's backup directory but the `keep`
    /// newest, as `context`'s identity.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn purge_store_backups(
        &self,
        context: &RequestContext,
        keep: usize,
    ) -> Result<()> {
        let context = self.node.admitted_caller(context)?;
        self.node.ops().purge_store_backups(context, keep).await
    }

    /// Go's `PrintDump`: every key of the node's store, one line each naming
    /// its namespace, the key and its value's size, as `context`'s identity
    /// and only with the `read-document` node permission.
    pub(crate) async fn print_dump(&self, context: &RequestContext) -> Result<Vec<String>> {
        self.node
            .ops()
            .print_dump_as(self.node.admitted_caller(context)?)
            .await
    }
}

#[cfg(all(test, not(target_arch = "wasm32"), feature = "car-backup"))]
mod tests {
    use std::pin::pin;
    use std::time::Duration;

    use defra_core::RequestContext;
    use futures::future::{select, Either};

    use crate::{Node, NodeConfig};

    /// Long enough for a shutdown that does not wait for the import to end.
    const SHUTDOWN: Duration = Duration::from_millis(500);

    /// A node with a network edge, so its requests are admitted, in
    /// development mode, the only one that imports without node access
    /// control.
    async fn node() -> Node {
        Node::builder()
            .with_config(NodeConfig {
                edge: Some(edge::testing::edge()),
                development: true,
                ..Default::default()
            })
            .build()
            .await
            .unwrap()
    }

    #[test]
    fn shutdown_drains_an_import_under_way() {
        workers::block_on(async {
            let node = node().await;
            let upload = node
                .core()
                .import_backup(&RequestContext::default())
                .await
                .unwrap();
            let shutdown = pin!(node.shutdown());
            let waited = pin!(edge::testing::edge().sleep(SHUTDOWN));
            let Either::Right((_, shutdown)) = select(shutdown, waited).await else {
                panic!("shutdown finished while an import was under way");
            };
            drop(upload);
            shutdown.await.unwrap();
        })
        .unwrap()
    }

    #[test]
    fn an_import_after_shutdown_begins_is_refused() {
        workers::block_on(async {
            let node = node().await;
            node.shutdown().await.unwrap();
            let refused = node
                .core()
                .import_backup(&RequestContext::default())
                .await
                .unwrap_err();
            assert_eq!(refused.to_string(), "the network runtime is shutting down");
        })
        .unwrap()
    }
}
