//! An explicit transaction as its owner holds it: by value, between requests,
//! and lent to the handles of the one request running on it.
//!
//! A request borrows the transaction through [`TxnTurn::context`]: the
//! transaction moves behind one shared reference for the request's handles.
//! Whatever needs it held alone (a statement savepoint, a registry request
//! that changes definitions, the commit) takes it back first, which works
//! once the request's handles are dropped and fails loud, never waits, while
//! one is still open. Dropping an owned transaction discards it, whatever
//! ended it: an abandon, the idle sweep, a dropped registry, a stopped pool.

use std::sync::Arc;

use defra_core::RequestContext;
use query::txn::{TransactionContext, TxnTurn};
use tracing::{error, warn};

use super::peers::PeerLease;
use crate::database::DB;
use crate::error::{Error, Result};
use crate::event::emission::TxnBroadcaster;
use crate::read::lensed::fetcher::FetcherCaches;
use crate::txn::context::DbTransactionContext;
use crate::txn::fence::CommitToken;
use crate::txn::lenses::TxnLensStore;
use crate::txn::owner::TxnId;
use crate::txn::{DbTxn, LentTxn};

// One per transaction, held by value: boxing the held transaction would
// allocate once per transaction for nothing.
#[allow(clippy::large_enum_variant)]
enum Lending {
    Held(DbTxn),
    Lent(LentTxn),
    Gone,
}

/// One explicit transaction, owned by the worker that began it.
pub(crate) struct OwnedTxn {
    id: TxnId,
    readonly: bool,
    txn: Lending,
    db: Arc<DB>,
    lens_store: Arc<TxnLensStore>,
    caches: FetcherCaches,
    broadcaster: Option<Arc<dyn TxnBroadcaster>>,
    /// A request opened a statement it has not closed yet.
    statement_open: bool,
    /// The transaction-local lenses visible when that statement began.
    statement_lenses: Option<rapidhash::RapidHashSet<lens::TransformId>>,
    /// A failed statement could not be undone: only a discard may end the
    /// transaction, so none of its writes ever commit.
    statement_stuck: bool,
    /// Its place among peers' transactions, given back when it ends.
    peer_lease: Option<PeerLease>,
}

impl OwnedTxn {
    pub(crate) fn new(
        id: TxnId,
        txn: DbTxn,
        db: Arc<DB>,
        broadcaster: Option<Arc<dyn TxnBroadcaster>>,
    ) -> Result<Self> {
        let readonly = txn.is_readonly()?;
        Ok(Self {
            id,
            readonly,
            lens_store: Arc::new(TxnLensStore::new(db.lens_store().clone())),
            txn: Lending::Held(txn),
            db,
            caches: FetcherCaches::default(),
            broadcaster,
            statement_open: false,
            statement_lenses: None,
            statement_stuck: false,
            peer_lease: None,
        })
    }

    /// This transaction holding `lease`, when a peer began it.
    pub(super) fn holding(mut self, lease: Option<PeerLease>) -> Self {
        self.peer_lease = lease;
        self
    }

    /// Fails once a failed statement could not be undone.
    fn usable(&self) -> Result<()> {
        if self.statement_stuck {
            return Err(Error::TxnStatementNotUndone);
        }
        Ok(())
    }

    /// The transaction for a request's handles to share.
    pub(crate) fn lend(&mut self) -> Result<LentTxn> {
        self.usable()?;
        let lent = match std::mem::replace(&mut self.txn, Lending::Gone) {
            Lending::Held(txn) => Arc::new(txn),
            Lending::Lent(txn) => txn,
            Lending::Gone => return Err(Error::TxnNotActive),
        };
        self.txn = Lending::Lent(Arc::clone(&lent));
        Ok(lent)
    }

    /// Refuses `context` while node access control, which it requires, is off
    /// in this transaction.
    pub(super) async fn require_node_acp(
        &mut self,
        db: &DB,
        context: &RequestContext,
    ) -> Result<()> {
        if !context.node_acp_required() {
            return Ok(());
        }
        let view = self.alone()?.acpstore()?;
        db.require_node_acp_in_txn(context, view).await
    }

    /// The transaction, held alone: every handle lent to a request is gone.
    pub(crate) fn alone(&mut self) -> Result<&mut DbTxn> {
        self.usable()?;
        self.held()
    }

    /// The transaction held alone, usable or not: to undo or discard it.
    fn held(&mut self) -> Result<&mut DbTxn> {
        if let Lending::Lent(_) = &self.txn {
            let Lending::Lent(lent) = std::mem::replace(&mut self.txn, Lending::Gone) else {
                return Err(Error::TxnNotActive);
            };
            match Arc::try_unwrap(lent) {
                Ok(txn) => self.txn = Lending::Held(txn),
                Err(lent) => {
                    self.txn = Lending::Lent(lent);
                    return Err(Error::TxnInUse);
                }
            }
        }
        match &mut self.txn {
            Lending::Held(txn) => Ok(txn),
            _ => Err(Error::TxnNotActive),
        }
    }

    /// Takes the transaction out, held alone, to end it.
    fn take(&mut self) -> Result<DbTxn> {
        self.held()?;
        match std::mem::replace(&mut self.txn, Lending::Gone) {
            Lending::Held(txn) => Ok(txn),
            _ => Err(Error::TxnNotActive),
        }
    }

    /// This transaction's lens registrations, visible to it alone until it
    /// commits.
    pub(crate) fn lens_store(&self) -> Arc<dyn lens::TransformStore> {
        self.lens_store.clone()
    }

    /// The store holding this transaction's own lens registrations.
    pub(crate) fn lens_registrations(&self) -> Arc<dyn lens::TransformStore> {
        self.lens_store.registrations()
    }

    /// What its requests' fetchers derived from its schema.
    pub(crate) fn caches(&self) -> FetcherCaches {
        self.caches.clone()
    }

    /// After a request: a statement it opened and never closed (it failed,
    /// it was cancelled, its deadline passed) is undone. One that cannot be
    /// undone leaves the transaction stuck: every later request and its
    /// commit fail, and only a discard ends it.
    pub(crate) fn after_request(&mut self) {
        if !std::mem::take(&mut self.statement_open) {
            return;
        }
        let undone = self
            .held()
            .and_then(|txn| txn.rollback_statement_savepoint());
        match undone {
            Ok(()) => {
                if let Some(lenses) = self.statement_lenses.take() {
                    self.lens_store.restore(lenses);
                }
            }
            Err(error) => {
                self.statement_stuck = true;
                error!(
                    txn_id = %self.id,
                    %error,
                    "failed to undo the statement a request left open; the transaction can only be discarded"
                );
            }
        }
    }

    pub(crate) fn begin_operation_statement(&mut self) -> Result<()> {
        self.alone()?.set_statement_savepoint()?;
        self.statement_open = true;
        self.statement_lenses = Some(self.lens_store.snapshot());
        Ok(())
    }

    pub(crate) fn end_operation_statement(&mut self, keep: bool) -> Result<()> {
        if keep {
            self.alone()?.release_statement_savepoint()?;
        } else {
            self.alone()?.rollback_statement_savepoint()?;
        }
        self.statement_open = false;
        if !keep {
            if let Some(lenses) = self.statement_lenses.take() {
                self.lens_store.restore(lenses);
            }
        } else {
            self.statement_lenses = None;
        }
        Ok(())
    }

    /// Commits the transaction, after every request queued before this.
    pub(crate) async fn commit(mut self, token: CommitToken) -> Result<()> {
        self.usable()?;
        self.take()?.force_commit_with_token(token).await
    }

    /// Commits the transaction, unless a provider told it owners its commit
    /// must confirm first: then it is kept, and the requests to confirm
    /// come back.
    pub(crate) async fn commit_unless_told(
        mut self,
        token: CommitToken,
    ) -> crate::txn::owner::Ending<Self, Result<Vec<query::prepared::PreparedInputRequest>>> {
        let requests = match self.alone() {
            Ok(txn) => txn.observed_owner_requests(),
            Err(error) => return crate::txn::owner::Ending::Ended(Err(error)),
        };
        if requests.is_empty() {
            return crate::txn::owner::Ending::Ended(self.commit(token).await.map(|()| requests));
        }
        crate::txn::owner::Ending::Kept(self, Ok(requests))
    }

    /// Commits the transaction when every provider owner answer it kept is
    /// confirmed as exactly itself by `confirmations`; otherwise rolls it
    /// back and fails with [`Error::OwnerChanged`].
    pub(crate) async fn commit_confirmed(
        mut self,
        token: CommitToken,
        confirmations: &[query::txn::OwnerAnswer],
    ) -> Result<()> {
        self.usable()?;
        let txn = self.take()?;
        if let Err(changed) = txn.observed_owners().confirm(confirmations) {
            txn.force_discard()?;
            return Err(match changed {
                query::QueryError::OwnerChanged(source) => source.into(),
                error => error.into(),
            });
        }
        txn.force_commit_with_token(token).await
    }

    /// Rolls the transaction back, after every request queued before this.
    pub(crate) fn discard(mut self) -> Result<()> {
        self.take()?.force_discard()
    }

    fn turn_error(error: Error) -> query::QueryError {
        crate::error::transaction_error(error)
    }
}

impl TxnTurn for OwnedTxn {
    fn is_readonly(&self) -> bool {
        self.readonly
    }

    fn context(&mut self) -> query::Result<Arc<dyn TransactionContext>> {
        let txn = self.lend().map_err(Self::turn_error)?;
        Ok(Arc::new(DbTransactionContext::new(
            self.db.clone(),
            self.id.to_string(),
            self.readonly,
            &txn,
            self.lens_store(),
            self.caches(),
            self.broadcaster.clone(),
        )))
    }

    fn begin_statement(&mut self) -> query::Result<()> {
        self.begin_operation_statement().map_err(Self::turn_error)
    }

    fn end_statement(&mut self, keep: bool) -> query::Result<()> {
        self.end_operation_statement(keep).map_err(Self::turn_error)
    }

    fn pin_collection(&mut self, version: Option<schema::CollectionVersion>) -> query::Result<()> {
        let txn = self.alone().map_err(Self::turn_error)?;
        match version {
            Some(version) => txn.pin_collection(crate::collection::Collection::new(
                version,
                txn.crdts().clone(),
            )),
            None => txn.unpin_collection(),
        }
        Ok(())
    }
}

impl Drop for OwnedTxn {
    /// A transaction that ends without a commit or a discard is discarded,
    /// always.
    fn drop(&mut self) {
        let txn = match std::mem::replace(&mut self.txn, Lending::Gone) {
            Lending::Held(txn) => txn,
            Lending::Lent(lent) => match Arc::try_unwrap(lent) {
                Ok(txn) => txn,
                Err(_) => {
                    warn!(
                        txn_id = %self.id,
                        "a handle outlived its request; the transaction ends when it drops"
                    );
                    return;
                }
            },
            Lending::Gone => return,
        };
        if let Err(error) = txn.force_discard() {
            error!(txn_id = %self.id, %error, "failed to discard an unfinished transaction");
        }
    }
}
