//! The store backups in the node's backup directory (`defra.backup.store`):
//! created, listed and purged. Each runs the function the HTTP route runs,
//! from `db::client::serve`, and answers its body. The core decides the
//! caller's access (`backup-store`, or development mode).

use db::client::serve;
use defra_core::RequestContext;
use serde::{Deserialize, Serialize};

use super::dispatch::{live, RpcService};
use super::frame::Failure;
use super::schema::{answer, done};

/// One operation on the store backups with its arguments.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum StoreBackupOperation {
    /// Backs the store up, and describes the backup, or names it with why its
    /// description does not read.
    Create,
    /// Every backup, oldest first.
    List,
    /// Deletes every backup but the `keep` newest.
    Purge { keep: usize },
}

impl StoreBackupOperation {
    /// Whether losing the answer leaves something undecided.
    pub(super) fn may_write(&self) -> bool {
        match self {
            Self::Create | Self::Purge { .. } => true,
            Self::List => false,
        }
    }
}

impl RpcService {
    /// The answer of `operation`, empty for a purge, as its HTTP route answers.
    /// A store backup is of the whole store, so a call that names a
    /// transaction is refused before the core is asked, as over HTTP, where an
    /// empty header names none.
    pub(super) async fn run_store_backup(
        &self,
        context: &RequestContext,
        txn: Option<String>,
        operation: StoreBackupOperation,
    ) -> Result<Vec<u8>, Failure> {
        live(context)?;
        let named = txn.as_deref().filter(|id| !id.is_empty());
        serve::outside_a_transaction(named).map_err(Failure::from)?;
        let client = self.client.as_ref();
        match operation {
            StoreBackupOperation::Create => {
                answer(serve::create_store_backup(client, context).await)
            }
            StoreBackupOperation::List => answer(serve::list_store_backups(client, context).await),
            StoreBackupOperation::Purge { keep } => {
                done(serve::purge_store_backups(client, context, keep).await)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::frame::Operation;

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.backup.store")]
    fn only_the_operations_that_change_the_backup_directory_may_write() {
        let wrote = |operation| Operation::StoreBackup(operation).may_write();
        assert!(wrote(StoreBackupOperation::Create));
        assert!(wrote(StoreBackupOperation::Purge { keep: 1 }));
        assert!(!wrote(StoreBackupOperation::List));
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.backup.store")]
    fn a_store_backup_is_never_an_operation_a_vera_node_refuses_or_collection_management_gates() {
        for operation in [
            StoreBackupOperation::Create,
            StoreBackupOperation::List,
            StoreBackupOperation::Purge { keep: 0 },
        ] {
            let operation = Operation::StoreBackup(operation);
            assert!(!operation.may_write_blocks());
            assert!(!operation.manages_collections());
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.backup.store")]
    fn a_purge_names_the_number_to_keep_and_nothing_else() {
        let read = |json: serde_json::Value| {
            defra_core::cbor::from_slice::<StoreBackupOperation>(
                &defra_core::cbor::to_vec(&json).unwrap(),
            )
        };
        assert_eq!(
            read(serde_json::json!({ "Purge": { "keep": 2 } })).unwrap(),
            StoreBackupOperation::Purge { keep: 2 }
        );
        assert!(read(serde_json::json!({ "Purge": { "keep": 2, "all": true } })).is_err());
        assert!(read(serde_json::json!({ "Purge": {} })).is_err());
        assert!(read(serde_json::json!({ "Purge": { "keep": -1 } })).is_err());
    }
}
