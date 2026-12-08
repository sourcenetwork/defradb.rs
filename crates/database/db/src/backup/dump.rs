use acp::nac::NodePermission;
use defra_core::RequestContext;
use storage::corekv::{IterOptions, Reader, Store};
use storage::namespace::Namespace;

use super::BackupError;
use crate::database::{DevelopmentOperation, DB};

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Go's `PrintDump`: every key of the store, one line each naming its
    /// namespace, the key and its value's size. As in Go, it checks no node
    /// permission; an edge that hands the lines to a caller gates them. Only
    /// a database in development mode serves it, whatever the caller.
    pub async fn print_dump(&self) -> crate::Result<Vec<String>> {
        self.require_development(DevelopmentOperation::Dump)?;
        self.print_dump_offline().await
    }

    /// [`Self::print_dump`] of a store no node serves, which its operator
    /// reads with `defradb server-dump`: there is no caller to refuse.
    pub async fn print_dump_offline(&self) -> crate::Result<Vec<String>> {
        let store = self.store();
        let txn = store
            .new_txn(true)
            .await
            .map_err(|source| BackupError::Dump {
                action: "failed to create read txn",
                source,
            })?;

        let mut lines = Vec::new();

        let namespaces = [
            Namespace::Datastore,
            Namespace::Blockstore,
            Namespace::Headstore,
            Namespace::Systemstore,
            Namespace::Peerstore,
            Namespace::Encstore,
            Namespace::Acpstore,
        ];

        for ns in &namespaces {
            let prefix = vec![ns.prefix()];
            let opts = IterOptions::new().with_prefix(prefix);

            let mut iter = txn
                .iterator(opts)
                .await
                .map_err(|source| BackupError::Dump {
                    action: "iterator error",
                    source,
                })?;

            while let Some(kv) = iter.next().await.map_err(|source| BackupError::Dump {
                action: "iteration error",
                source,
            })? {
                let key_display = String::from_utf8_lossy(&kv.key);
                lines.push(format!(
                    "[{:?}] {} ({} bytes)",
                    ns,
                    key_display,
                    kv.value.len()
                ));
            }

            iter.close().await.map_err(|source| BackupError::Dump {
                action: "close error",
                source,
            })?;
        }

        Ok(lines)
    }

    /// [`Self::print_dump`] for the caller `context` names, which needs the
    /// `read-document` node permission: the lines hand it the store's keys,
    /// where Go's `PrintDump` only logs them and checks nothing.
    pub async fn print_dump_as(&self, context: &RequestContext) -> crate::Result<Vec<String>> {
        self.check_node_access_as(context, NodePermission::DocumentRead)
            .await?;
        self.print_dump().await
    }
}
