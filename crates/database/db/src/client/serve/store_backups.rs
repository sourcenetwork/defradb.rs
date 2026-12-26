//! Store backups (`defra.backup.store`): created, listed and purged in the
//! node's backup directory. The core decides the caller's access
//! (`backup-store`, or development mode) and copies off the workers; what a
//! surface adds is that a store backup is of the whole store, never of a
//! transaction's view.

use defra_core::RequestContext;
use query::error::{AnswerKind, ErrorAnswer};

use super::{answer, Served};
use crate::backup::ListedStoreBackup;
use crate::Client;

/// What a call that names a transaction is answered, with status 400.
pub const STORE_BACKUP_IN_TRANSACTION: &str = "store backups do not run in a transaction";

/// Refuses a store backup that names a transaction (`txn` is its name, if the
/// caller gave one).
pub fn outside_a_transaction(txn: Option<&str>) -> Served<()> {
    match txn {
        Some(_) => Err(ErrorAnswer::new(
            AnswerKind::BadRequest,
            STORE_BACKUP_IN_TRANSACTION,
        )),
        None => Ok(()),
    }
}

/// Backs the store up and describes the backup, or names it with why its
/// description does not read.
pub async fn create_store_backup(
    client: &dyn Client,
    context: &RequestContext,
) -> Served<ListedStoreBackup> {
    client.create_store_backup(context).await.map_err(answer)
}

/// Every backup, oldest first.
pub async fn list_store_backups(
    client: &dyn Client,
    context: &RequestContext,
) -> Served<Vec<ListedStoreBackup>> {
    client.list_store_backups(context).await.map_err(answer)
}

/// Deletes every backup but the `keep` newest.
pub async fn purge_store_backups(
    client: &dyn Client,
    context: &RequestContext,
    keep: usize,
) -> Served<()> {
    client
        .purge_store_backups(context, keep)
        .await
        .map_err(answer)
}
