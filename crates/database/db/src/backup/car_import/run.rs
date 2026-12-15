//! The import task: authorize, then restore the file as its caller sends it.

use std::sync::Arc;

use acp::nac::NodePermission;
use defra_core::RequestContext;
use storage::corekv::Store;

use super::restore::Restore;
use super::upload::{Input, Upload};
use crate::backup::access::authorize;
use crate::backup::BackupError;
use crate::txn::DbTxn;
use crate::{DevelopmentOperation, DB};

/// Runs the import as the identity acting in `context`, reading the file from
/// `input`, and tells the caller how it ended.
pub(super) async fn run<S>(context: &RequestContext, database: &Arc<DB<S>>, input: Input)
where
    S: Store + 'static,
{
    let outcome = import(context, database, &input).await;
    if let Err(error) = &outcome {
        tracing::warn!(%error, "backup import failed");
    }
    input.end(outcome);
}

async fn import<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    input: &Input,
) -> crate::Result<()>
where
    S: Store + 'static,
{
    allowed(context, database).await?;
    // Held to the end, so the orphan sweep keeps what this run stores.
    let turn = crate::backup::ImportTurn::take(database).await?;
    input.ready();
    let outcome = feed_upload(context, database, input).await;
    if let Err(error) = turn.end().await {
        tracing::warn!(%error, "releasing the blocks peers deferred while imports ran failed");
    }
    outcome
}

/// Restores the upload `input` delivers until it ends or stops.
async fn feed_upload<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    input: &Input,
) -> crate::Result<()>
where
    S: Store + 'static,
{
    let mut restore = Restore::new(context, database)?;
    loop {
        match input.next().await {
            Some(Upload::Bytes(bytes)) => restore.feed(&bytes).await?,
            Some(Upload::End) => return restore.end().await,
            None => return Err(BackupError::ImportStopped.into()),
        }
    }
}

/// With node access control enabled, the `backup-import` permission; else
/// development mode (`defra.backup.car.access`), decided before anything is
/// read or written.
async fn allowed<S>(context: &RequestContext, database: &DB<S>) -> crate::Result<()>
where
    S: Store,
{
    let txn = database.new_txn(true).await?;
    let decided = allowed_in(context, database, &txn).await;
    let _ = txn.discard();
    decided
}

/// [`allowed`], decided in `txn`: each of the import's write transactions
/// checks it again, so a `backup-import` revoked while the import runs
/// stops it at its next write, and a revocation that commits while a write
/// is under way aborts that write.
pub(crate) async fn allowed_in<S>(
    context: &RequestContext,
    database: &DB<S>,
    txn: &DbTxn<S>,
) -> crate::Result<()>
where
    S: Store,
{
    authorize(
        context,
        database,
        txn,
        NodePermission::BackupImport,
        DevelopmentOperation::BackupImport,
    )
    .await
}
