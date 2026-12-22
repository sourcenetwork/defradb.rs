//! Who may export or import a block backup (`defra.backup.car.access`).

use std::sync::Arc;

use acp::nac::NodePermission;
use defra_core::RequestContext;
use identity::Did;

use crate::access::nac::{acting_did, authorized as permitted};
use crate::txn::DbTxn;
use crate::{DevelopmentOperation, DB};

/// With node access control enabled, `permission`; else development mode,
/// refused as `operation`. Status and decision come from one load of node
/// access control in `txn`, read before anything else is.
pub(super) async fn authorize(
    context: &RequestContext,
    database: &DB,
    txn: &DbTxn,
    permission: NodePermission,
    operation: DevelopmentOperation,
) -> crate::Result<()> {
    let development = || database.require_development(operation);
    let Some(nac) = database.nac_manager() else {
        return development();
    };
    if !nac.binds_transactions() {
        // Decided outside the transaction, as remote ACP answers are
        // (`defra.acp.remote_relationship_prepared`).
        return match nac.is_enabled().await {
            true => database.check_node_access_as(context, permission).await,
            false => development(),
        };
    }
    let identity = acting_did(context);
    let node = identity.is_some() && identity == database.node_did();
    let acting = identity.unwrap_or_else(Did::wildcard);
    let decided = nac
        .decide_bound_in_txn(txn.acpstore()?, &acting, &permission.go_order(), true)
        .await?;
    match decided {
        // The node's own identity holds every permission.
        Some(_) if node => Ok(()),
        Some(decided) => permitted(decided),
        None => development(),
    }
}

/// Whether the import is allowed, decided in `txn`: each of the import's write transactions
/// checks it again, so a `backup-import` revoked while the import runs
/// stops it at its next write, and a revocation that commits while a write
/// is under way aborts that write.
pub(crate) async fn allowed_in(
    context: &RequestContext,
    database: &DB,
    txn: &DbTxn,
) -> crate::Result<()> {
    authorize(
        context,
        database,
        txn,
        NodePermission::BackupImport,
        DevelopmentOperation::BackupImport,
    )
    .await
}

/// `authorize` decided on its own, before the export or import it lets go
/// on: for a caller that must know its permission before it reads the files a
/// request names (`defra.backup.car.access`). It reads node access control in
/// a transaction of its own, so a caller uses it only when nothing else decides
/// first; the export and import decide again in the snapshot they read.
pub async fn may(
    context: &RequestContext,
    database: &Arc<DB>,
    permission: NodePermission,
    operation: DevelopmentOperation,
) -> crate::Result<()> {
    let txn = database.new_txn(true).await?;
    let decided = authorize(context, database, &txn, permission, operation).await;
    let _ = txn.discard();
    decided
}
