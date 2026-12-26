//! Transaction registry for query execution.
//!
//! This module provides the `DbTransactionRegistry` which implements the query crate's
//! `TransactionRegistry` trait, enabling transaction-aware query execution.
//!
//! # Architecture
//!
//! ```text
//! query crate                          db crate
//! ───────────                          ────────
//! TransactionRegistry (trait)    <--   DbTransactionRegistry (impl)
//! TxnTurn (trait)                <--   OwnedTxn (impl)
//! TransactionContext (trait)     <--   DbTransactionContext (impl)
//! ```
//!
//! Each explicit transaction is owned by one worker of the registry's pool
//! for its whole life (`crate::txn::owner`): its ID names the worker, every
//! request, commit, discard and abandon for it is a message to that worker,
//! and the worker runs them one at a time in the order they arrived. The
//! registry is the workers' own tables, nothing shared besides.

use defra_core::thread_bounds::MaybeSend;
use defra_core::RequestContext;
use futures::future::LocalBoxFuture;
use query::error::TransactionError;
use std::sync::Arc;
use std::time::Duration;
use storage::corekv::{IterOptions, Key};

use crate::collection::Collection;
use crate::database::DB;
use crate::error::{Error, Result};
use crate::txn::fence::CommitFences;
use crate::txn::owner::{Owners, PreparedRun, TxnId, Unavailable};

mod blocks;
mod caller;
mod cleanup;
mod collections;
mod docs;
mod indexes;
mod lenses;
mod lifecycle;
pub(crate) mod owned;
mod patches;
mod peers;
mod purge;
mod schemas;
mod views;

use caller::Caller;
use owned::OwnedTxn;
use peers::PeerTransactions;
pub use peers::{DEFAULT_PEER_TRANSACTIONS, PEER_TRANSACTIONS_IN_ALL};

/// Default max idle age for explicit HTTP transactions.
pub const DEFAULT_TRANSACTION_IDLE_TIMEOUT: Duration = Duration::from_secs(600);

/// Default interval between explicit HTTP transaction cleanup sweeps.
pub const DEFAULT_TRANSACTION_CLEANUP_INTERVAL: Duration = Duration::from_secs(60);

/// How long a transaction a peer began may go unused.
#[cfg(not(target_arch = "wasm32"))]
const PEER_TRANSACTION_IDLE_TIMEOUT: Duration = DEFAULT_TRANSACTION_IDLE_TIMEOUT;

/// Result of a stale transaction cleanup operation.
///
/// Provides visibility into both successful cleanups and failures,
/// allowing callers to monitor for resource leaks.
#[derive(Debug, Clone, Default)]
pub struct CleanupResult {
    /// Number of transactions successfully cleaned up.
    pub cleaned: usize,
    /// Transactions that failed to clean up: (transaction_id, error_message).
    pub failed: Vec<(String, String)>,
}

impl CleanupResult {
    /// Returns true if all cleanup operations succeeded.
    pub fn is_complete(&self) -> bool {
        self.failed.is_empty()
    }

    /// Total number of transactions that were attempted to be cleaned.
    pub fn attempted(&self) -> usize {
        self.cleaned + self.failed.len()
    }
}

/// Who may send requests to a transaction once it has begun.
///
/// Modeled by `proofs/tla/TxnAdmission.tla` and `proofs/lean/TxnAdmission`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TxnOwnership {
    /// Only requests acting as the identity that began it, so one caller of a
    /// shared node cannot reach another's transaction. Peers' requests are
    /// always kept apart by identity, or by peer without one.
    #[default]
    ByIdentity,
    /// Every request made on the node: the process embedding the node is its only caller, and
    /// the identity a request acts as names the user it serves, as in Go. That
    /// identity still decides access control inside the transaction.
    Embedder,
}

/// Transaction registry that manages database transactions for query execution.
///
/// Implements `query::TransactionRegistry`. The transactions live on the
/// workers of a [`workers::Pool`]: the one given at construction, else the
/// database's, else the process's default pool. In a browser the page's
/// one worker owns them all.
pub struct DbTransactionRegistry {
    db: Arc<DB>,
    /// The workers' tables; an error when no pool could be had, which every
    /// request then reports.
    owners: std::result::Result<Owners<OwnedTxn, Caller>, workers::Error>,
    broadcaster: Option<Arc<dyn crate::event::emission::TxnBroadcaster>>,
    ownership: TxnOwnership,
    peers: PeerTransactions,
}

impl DbTransactionRegistry {
    /// A registry whose transactions live on the database's pool.
    ///
    /// Use `with_broadcaster` when running with the P2P stack so that
    /// committed transactional writes are forwarded to peers.
    pub fn new(db: Arc<DB>) -> Self {
        let pool = pool_of(&db);
        Self::on(db, pool, None)
    }

    /// Create a transaction registry that forwards committed writes to a
    /// `TxnBroadcaster`. Each contained transaction's success callbacks will
    /// call `broadcaster.broadcast_update` in addition to publishing to the
    /// local event bus.
    pub fn with_broadcaster(
        db: Arc<DB>,
        broadcaster: Arc<dyn crate::event::emission::TxnBroadcaster>,
    ) -> Self {
        let pool = pool_of(&db);
        Self::on(db, pool, Some(broadcaster))
    }

    /// A registry whose transactions live on the workers of `pool`, each
    /// owned by the worker that began it.
    pub fn with_pool(
        db: Arc<DB>,
        pool: workers::Pool,
        broadcaster: Option<Arc<dyn crate::event::emission::TxnBroadcaster>>,
    ) -> Self {
        Self::on(db, Ok(pool), broadcaster)
    }

    fn on(
        db: Arc<DB>,
        pool: std::result::Result<workers::Pool, workers::Error>,
        broadcaster: Option<Arc<dyn crate::event::emission::TxnBroadcaster>>,
    ) -> Self {
        Self {
            owners: owners_on(pool, db.commit_fences()),
            db,
            broadcaster,
            ownership: TxnOwnership::default(),
            peers: PeerTransactions::new(DEFAULT_PEER_TRANSACTIONS),
        }
    }

    /// This registry, admitting requests to its transactions as `ownership`
    /// says.
    pub fn with_ownership(mut self, ownership: TxnOwnership) -> Self {
        self.ownership = ownership;
        self
    }

    /// This registry, letting each peer have `per_peer` transactions open at
    /// once, in place of the default.
    pub fn with_peer_transactions(mut self, per_peer: usize) -> Self {
        self.peers = PeerTransactions::new(per_peer);
        self
    }

    /// The owner key of the request `context` serves.
    fn caller(&self, context: &RequestContext) -> Caller {
        Caller::of(self.ownership, context)
    }

    /// Get the database instance.
    pub fn db(&self) -> &Arc<DB> {
        &self.db
    }

    /// Get all collection names from the DB.
    ///
    /// Uses the process-wide cache. For transaction-scoped access,
    /// use the transaction's collection cache directly.
    pub fn collection_names(&self) -> Result<Vec<String>> {
        self.db.list_collections()
    }

    /// Get a collection by name from the DB.
    ///
    /// Uses the process-wide cache. For transaction-scoped access,
    /// use the transaction's collection cache directly.
    pub fn collection(&self, name: &str) -> Result<Option<Collection>> {
        self.db.get_collection(name)
    }

    /// Get the number of active transactions in the registry.
    pub fn active_transaction_count(&self) -> Result<usize> {
        Ok(self.owners.as_ref().map_or(0, Owners::len))
    }

    /// Make the next commit of `txn_id` fail in its before-commit pass.
    ///
    /// The callback runs before the storage commit, so nothing can be durable
    /// when it refuses the commit. Testo uses this to exercise a non-conflict
    /// `not_committed` outcome.
    #[cfg(feature = "testing")]
    pub async fn arm_next_commit_refusal_as(
        &self,
        context: &RequestContext,
        txn_id: &str,
    ) -> Result<()> {
        self.in_txn(context, txn_id, |owned| {
            Box::pin(async move {
                owned.alone()?.before_commit(Box::new(|| {
                    Err(storage::corekv::Error::Other(
                        "injected before-commit refusal".into(),
                    ))
                }))
            })
        })
        .await
    }

    /// Go's `checkNodeAccess` for `context`'s caller, read inside transaction
    /// `txn_id`: the grants it decides on are the transaction's own reads, so
    /// a revocation that commits first aborts the transaction at its commit,
    /// as an autocommit operation's check in its own transaction does.
    pub async fn check_node_access_in_txn_as(
        &self,
        context: &RequestContext,
        txn_id: &str,
        permission: acp::nac::NodePermission,
    ) -> Result<()> {
        let db = self.db.clone();
        let request = context.clone();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let view = owned.alone()?.acpstore()?;
                db.check_node_access_in_txn(&request, view, permission)
                    .await
            })
        })
        .await
    }

    /// Check `permissions` in order on the node object inside transaction
    /// `txn_id`, in one evaluation.
    pub async fn check_node_permissions_in_txn_as(
        &self,
        context: &RequestContext,
        txn_id: &str,
        permissions: &[acp::nac::NodePermission],
    ) -> Result<()> {
        let db = self.db.clone();
        let request = context.clone();
        let permissions = permissions.to_vec();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let view = owned.alone()?.acpstore()?;
                db.check_node_permissions_in_txn(&request, view, &permissions)
                    .await
            })
        })
        .await
    }

    /// Check `permission` against `collection:<collection_id>` inside
    /// transaction `txn_id`, in one evaluation.
    pub async fn check_collection_access_in_txn_as(
        &self,
        context: &RequestContext,
        txn_id: &str,
        collection_id: &str,
        permission: acp::nac::NodePermission,
    ) -> Result<()> {
        let db = self.db.clone();
        let request = context.clone();
        let collection_id = collection_id.to_owned();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let view = owned.alone()?.acpstore()?;
                db.check_collection_access_in_txn(&request, view, &collection_id, permission)
                    .await
            })
        })
        .await
    }

    /// Check `permissions` in order against `collection:<collection_id>`
    /// inside transaction `txn_id`, in one evaluation.
    pub async fn check_collection_permissions_in_txn_as(
        &self,
        context: &RequestContext,
        txn_id: &str,
        collection_id: &str,
        permissions: &[acp::nac::NodePermission],
    ) -> Result<()> {
        let db = self.db.clone();
        let request = context.clone();
        let collection_id = collection_id.to_owned();
        let permissions = permissions.to_vec();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let view = owned.alone()?.acpstore()?;
                db.check_collection_permissions_in_txn(&request, view, &collection_id, &permissions)
                    .await
            })
        })
        .await
    }

    /// Stage a collection-level NAC relationship change inside an explicit
    /// transaction `txn_id`. A refusal or failure rolls back its statement
    /// savepoint without touching earlier staged work in `txn_id`, and any
    /// audit event runs only when `txn_id` commits.
    pub(crate) async fn change_nac_collection_relationship_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
        change: crate::nac::NacChange,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> Result<bool> {
        let db = self.db.clone();
        let request = context.clone();
        let collection = collection.to_owned();
        let relation = relation.to_owned();
        let target_actor = target_actor.to_owned();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                if owned.alone()?.is_readonly()? {
                    return Err(Error::Storage(storage::Error::ReadOnlyTxn));
                }
                owned.begin_operation_statement()?;
                let outcome = db
                    .change_nac_collection_relationship_with_txn(
                        owned.alone()?,
                        &request,
                        change,
                        &collection,
                        &relation,
                        &target_actor,
                    )
                    .await
                    .map_err(Error::from);
                finish_statement(owned, outcome)
            })
        })
        .await
    }

    fn owners(&self) -> std::result::Result<&Owners<OwnedTxn, Caller>, Unavailable> {
        self.owners
            .as_ref()
            .map_err(|error| Unavailable::Pool(error.clone()))
    }

    /// Runs `work` on transaction `txn_id`, on the worker that owns it, after
    /// every request for it that arrived earlier, for the request `context`
    /// serves.
    fn in_txn<'registry, T, W>(
        &'registry self,
        context: &RequestContext,
        txn_id: &'registry str,
        work: W,
    ) -> impl std::future::Future<Output = Result<T>> + use<'registry, T, W>
    where
        T: MaybeSend + 'static,
        W: InTxnCallback<T> + MaybeSend + 'static,
    {
        self.in_txn_for(context, context, txn_id, work)
    }

    /// [`Self::in_txn`] where `owner` admits the turn and `context` is the
    /// caller whose access the work checks.
    fn in_txn_for<'registry, T, W>(
        &'registry self,
        owner: &RequestContext,
        context: &RequestContext,
        txn_id: &'registry str,
        work: W,
    ) -> impl std::future::Future<Output = Result<T>> + use<'registry, T, W>
    where
        T: MaybeSend + 'static,
        W: InTxnCallback<T> + MaybeSend + 'static,
    {
        let db = self.db.clone();
        let prepared = self
            .parse_in_txn_target(owner, txn_id)
            .map(|(owners, id, caller)| {
                let scope = context.clone();
                owners.prepare_run_async_after(
                    id,
                    &caller,
                    async move |owned: &mut OwnedTxn| {
                        owned.require_node_acp(&db, &scope).await?;
                        scope.mirror(work(owned)).await
                    },
                    OwnedTxn::after_request,
                )
            });
        let asked = context.node_acp_required().then(|| context.clone());
        async move {
            // Before anything is said about the transaction itself.
            if let Some(context) = asked {
                self.db.require_node_acp(&context).await?;
            }
            self.await_in_txn(txn_id, prepared).await
        }
    }

    fn parse_in_txn_target(
        &self,
        owner: &RequestContext,
        txn_id: &str,
    ) -> Result<(&Owners<OwnedTxn, Caller>, TxnId, Caller)> {
        let id =
            TxnId::parse(txn_id).ok_or_else(|| Error::TransactionNotFound(txn_id.to_string()))?;
        let owners = self
            .owners()
            .map_err(|error| Error::Other(error.to_string()))?;
        Ok((owners, id, self.caller(owner)))
    }

    async fn await_in_txn<T>(
        &self,
        txn_id: &str,
        prepared: Result<Option<PreparedRun<OwnedTxn, Caller, Result<T>>>>,
    ) -> Result<T>
    where
        T: MaybeSend + 'static,
    {
        let prepared = prepared?;
        let owners = self
            .owners()
            .map_err(|error| Error::Other(error.to_string()))?;
        match owners.run_prepared(prepared).await {
            Ok(result) => result,
            Err(error) => Err(map_in_txn_unavailable(txn_id, error)),
        }
    }
}

/// Ends the statement `txn` opened with `set_statement_savepoint` for one
/// operation: kept when it succeeded, rolled back when it failed, so a
/// failure part way leaves none of its writes, catalog changes or commit
/// callbacks in the caller's transaction.
fn finish_statement<T>(owned: &mut OwnedTxn, outcome: Result<T>) -> Result<T> {
    owned.end_operation_statement(outcome.is_ok())?;
    outcome
}

/// Maps an owner-layer error from an internal `in_txn` call into a `db::Error`.
fn map_in_txn_unavailable(txn_id: &str, error: Unavailable) -> Error {
    match error {
        Unavailable::NotFound => Error::TransactionNotFound(txn_id.to_string()),
        other => Error::Other(other.to_string()),
    }
}

/// A registry error, as the query layer reports it.
fn unavailable(error: Unavailable, handle: &query::txn::TransactionHandle) -> query::QueryError {
    match error {
        Unavailable::NotFound => {
            TransactionError::not_found(format!("transaction '{handle}' not found"))
        }
        other => TransactionError::execution(other.to_string()),
    }
    .into()
}

/// The pool a registry built without one runs on: the database's, else the
/// process's default pool (a test, a one-shot tool).
fn pool_of(db: &DB) -> std::result::Result<workers::Pool, workers::Error> {
    db.resolve_pool()
}

#[cfg(not(target_family = "wasm"))]
fn owners_on<T, K>(
    pool: std::result::Result<workers::Pool, workers::Error>,
    fences: &Arc<CommitFences>,
) -> std::result::Result<Owners<T, K>, workers::Error>
where
    T: defra_core::thread_bounds::MaybeSend + 'static,
    K: crate::txn::owner::OwnerKey,
{
    if let Err(error) = &pool {
        tracing::error!(%error, "no worker can own transactions; every transaction request will fail");
    }
    pool.map(|pool| Owners::fenced(pool, Arc::clone(fences)))
}

/// The page's one worker owns every transaction, whichever pool drives it.
#[cfg(target_family = "wasm")]
fn owners_on<T, K>(
    _pool: std::result::Result<workers::Pool, workers::Error>,
    fences: &Arc<CommitFences>,
) -> std::result::Result<Owners<T, K>, workers::Error>
where
    T: 'static,
    K: crate::txn::owner::OwnerKey,
{
    Ok(Owners::here(Arc::clone(fences)))
}

trait InTxnCallback<T>:
    for<'input> FnOnce(&'input mut OwnedTxn) -> LocalBoxFuture<'input, Result<T>>
where
    T: MaybeSend + 'static,
{
}

impl<CallbackImplementation, T> InTxnCallback<T> for CallbackImplementation
where
    T: MaybeSend + 'static,
    CallbackImplementation:
        for<'input> FnOnce(&'input mut OwnedTxn) -> LocalBoxFuture<'input, Result<T>> + ?Sized,
{
}
