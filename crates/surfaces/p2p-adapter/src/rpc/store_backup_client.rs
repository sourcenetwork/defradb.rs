//! The client's operations on a peer's store backups: one method each.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a call to a peer fails as `CallError` says, which its caller matches on; the crate's own `Result` carries the errors of its P2P operations"
    )
)]

use db::backup::ListedStoreBackup;

use super::client::{CallError, RpcClient};
use super::frame::Operation;
use super::store_backup::StoreBackupOperation;

impl RpcClient {
    /// Backs the peer's store up into its backup directory, and describes the
    /// backup, or names it with why its description does not read.
    pub async fn create_store_backup(&self) -> Result<ListedStoreBackup, CallError> {
        let operation = Operation::StoreBackup(StoreBackupOperation::Create);
        self.json(None, operation).await
    }

    /// Every backup in the peer's backup directory, oldest first.
    pub async fn list_store_backups(&self) -> Result<Vec<ListedStoreBackup>, CallError> {
        let operation = Operation::StoreBackup(StoreBackupOperation::List);
        self.json(None, operation).await
    }

    /// Deletes every backup in the peer's backup directory but the `keep`
    /// newest.
    pub async fn purge_store_backups(&self, keep: usize) -> Result<(), CallError> {
        let operation = Operation::StoreBackup(StoreBackupOperation::Purge { keep });
        self.call(None, operation).await.map(drop)
    }
}
