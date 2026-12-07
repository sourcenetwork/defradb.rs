//! One request's view of its transaction, on the worker that owns it.
//!
//! An explicit transaction turn or an engine attempt lends the transaction
//! to the context, which hands it to the request's handles: one lensed fetcher for the
//! whole request, a mutator and a collection provider made on demand. They
//! share the transaction through `&self`, with no lock. None of them holds
//! it: the owner does, and takes it back once no operation of theirs is in
//! flight; a handle kept past its request finds the transaction gone.

use std::sync::{Arc, Weak};

use defra_core::thread_bounds::{MaybeBoxFuture, MaybeSend};
use query::fetcher::CollectionProvider;
use query::mutator::DocMutator;
use query::runner::DocFetcher;
use query::txn::{AcpRegistrationProjection, TransactionContext};
use storage::corekv::Store;

use crate::collection::provider::TxnCollectionProvider;
use crate::database::DB;
use crate::event::emission::TxnBroadcaster;
use crate::read::lensed::fetcher::{FetcherCaches, LensedDocFetcher};
use crate::txn::{DbTxn, LentTxn};
use crate::write::doc::DbDocMutator;

/// One request's view of its transaction.
pub struct DbTransactionContext<S>
where
    S: Store + 'static,
{
    db: Arc<DB<S>>,
    id: String,
    readonly: bool,
    txn: Weak<DbTxn<S>>,
    fetcher: Arc<LensedDocFetcher<S>>,
    broadcaster: Option<Arc<dyn TxnBroadcaster>>,
}

impl<S> DbTransactionContext<S>
where
    S: Store + 'static,
{
    pub(crate) fn new(
        db: Arc<DB<S>>,
        id: String,
        readonly: bool,
        txn: &LentTxn<S>,
        lens_store: Arc<dyn lens::TransformStore>,
        caches: FetcherCaches,
        broadcaster: Option<Arc<dyn TxnBroadcaster>>,
    ) -> Self {
        let fetcher = Arc::new(LensedDocFetcher::lent(db.clone(), txn, lens_store, caches));
        Self {
            db,
            id,
            readonly,
            txn: Arc::downgrade(txn),
            fetcher,
            broadcaster,
        }
    }
}

impl<S> TransactionContext for DbTransactionContext<S>
where
    S: Store + 'static,
{
    fn id(&self) -> &str {
        &self.id
    }

    fn is_readonly(&self) -> bool {
        self.readonly
    }

    fn on_commit(&self, callback: storage::corekv::OnCommit) -> query::error::Result<()> {
        self.txn
            .upgrade()
            .ok_or_else(|| query::error::QueryError::execution("transaction is no longer active"))?
            .on_commit(callback)
            .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    fn doc_fetcher(&self) -> Arc<dyn DocFetcher> {
        self.fetcher.clone()
    }

    fn doc_mutator(&self) -> Option<Arc<dyn DocMutator>> {
        if self.readonly {
            return None;
        }
        let txn = self.txn.upgrade()?;
        Some(Arc::new(DbDocMutator::lent_with_broadcaster(
            self.db.clone(),
            &txn,
            self.broadcaster.clone(),
        )))
    }

    fn collection_provider(&self) -> Option<Arc<dyn CollectionProvider>> {
        let txn = self.txn.upgrade()?;
        Some(Arc::new(TxnCollectionProvider::new(self.db.clone(), &txn)))
    }

    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn acp_registration_projection(&self) -> Option<Arc<AcpRegistrationProjection>> {
        Some(
            self.txn
                .upgrade()
                .map(|txn| txn.acp_registration_projection())
                .unwrap_or_else(|| Arc::new(AcpRegistrationProjection::detached())),
        )
    }

    fn observed_owners(&self) -> Option<Arc<query::txn::ObservedOwners>> {
        Some(self.txn.upgrade()?.observed_owners())
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Run a write with a fresh transaction context on every engine attempt.
    /// The context's ID is empty for autocommit. A closure error aborts the
    /// operation and is returned as the caller's error type.
    pub async fn transact_with_context<T, F, E>(
        self: &Arc<Self>,
        mut run: F,
    ) -> std::result::Result<T, E>
    where
        F: TransactWithContextCallback<S, T, E> + MaybeSend + 'static,
        T: Send + 'static,
        E: From<crate::Error> + Send + 'static,
    {
        let db = Arc::clone(self);
        self.transact_db_with_txn(move |txn| {
            let context = DbTransactionContext::new(
                db.clone(),
                String::new(),
                false,
                txn,
                db.lens_store().clone(),
                Default::default(),
                None,
            );
            run(context)
        })
        .await
    }
}

/// The write [`DB::transact_with_context`] runs on every engine attempt.
pub trait TransactWithContextCallback<S, T, E>:
    FnMut(DbTransactionContext<S>) -> MaybeBoxFuture<'static, std::result::Result<T, E>>
where
    S: Store + 'static,
{
}

impl<CallbackImplementation, S, T, E> TransactWithContextCallback<S, T, E>
    for CallbackImplementation
where
    S: Store + 'static,
    CallbackImplementation: FnMut(DbTransactionContext<S>) -> MaybeBoxFuture<'static, std::result::Result<T, E>>
        + ?Sized,
{
}
