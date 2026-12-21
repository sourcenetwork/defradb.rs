//! Store backups (`defra.backup.store`): the node's whole store, backed up
//! into its backup directory, listed and purged there, for the caller the
//! node's access control allows. The copying itself is the storage crate's
//! [`storage::StoreBackups`], which runs it off the database's workers. A
//! create or a purge waits for the node's turn behind the one under way, and
//! asks again once it has it: the caller's permission may have been taken
//! away while it waited.

use std::sync::Arc;

use acp::nac::NodePermission;
use defra_core::RequestContext;
use storage::{ListedStoreBackup, StoreBackupError, StoreBackupTurn, StoreBackups};

use super::access::authorize;
use super::BackupError;
use crate::{DevelopmentOperation, DB};

/// Backs the store up into the node's backup directory as the identity
/// acting in `context`, and describes the backup, or names it when its
/// description cannot be read.
pub async fn create_store_backup_as(
    context: &RequestContext,
    database: &Arc<DB>,
) -> crate::Result<ListedStoreBackup> {
    let (backups, turn) = in_turn(context, database).await?;
    backups.create(turn).await.map_err(refused)
}

/// Every backup in the node's backup directory, oldest first, as the
/// identity acting in `context`.
pub async fn list_store_backups_as(
    context: &RequestContext,
    database: &Arc<DB>,
) -> crate::Result<Vec<ListedStoreBackup>> {
    allowed(context, database)
        .await?
        .list()
        .await
        .map_err(refused)
}

/// Deletes every backup in the node's backup directory but the `keep`
/// newest, as the identity acting in `context`.
pub async fn purge_store_backups_as(
    context: &RequestContext,
    database: &Arc<DB>,
    keep: usize,
) -> crate::Result<()> {
    let (backups, turn) = in_turn(context, database).await?;
    backups.purge(turn, keep).await.map_err(refused)
}

/// The node's store backups and its turn to change them, once `context` may
/// use them both before and after it waited for the turn.
async fn in_turn<'a>(
    context: &RequestContext,
    database: &'a DB,
) -> crate::Result<(&'a Arc<StoreBackups>, StoreBackupTurn)> {
    let backups = allowed(context, database).await?;
    let turn = backups.turn().await.map_err(refused)?;
    allowed(context, database).await?;
    Ok((backups, turn))
}

/// The node's store backups, once `context` may use them: with node access
/// control, `backup-store`; else development mode. Decided before the store
/// or the backup directory is touched.
async fn allowed<'a>(
    context: &RequestContext,
    database: &'a DB,
) -> crate::Result<&'a Arc<StoreBackups>> {
    let txn = database.new_txn(true).await?;
    let decided = authorize(
        context,
        database,
        &txn,
        NodePermission::BackupStore,
        DevelopmentOperation::BackupStore,
    )
    .await;
    let _ = txn.discard();
    decided?;
    database
        .store_backups()
        .ok_or_else(|| refused(StoreBackupError::NoDirectory.into()))
}

/// A store backup's own refusal or failure, its text unchanged; any other
/// storage error as the database reports one.
fn refused(error: storage::Error) -> crate::Error {
    match error {
        storage::Error::StoreBackup(failure) => BackupError::Store(failure).into(),
        error => error.into(),
    }
}
