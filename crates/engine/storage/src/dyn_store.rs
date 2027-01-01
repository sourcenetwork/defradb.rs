//! Type-erased [`Store`] wrapper.
//!
//! Erasing the concrete backend at construction time collapses the per-backend
//! monomorphization fan-out (DB, blockstore, P2P sync stack) into a single
//! `DynStore` copy-set. `impl Store for DynStore` forwards the inner
//! `Pin<Box<dyn Future>>` directly without an intermediate `async_trait`
//! wrapper, so erasing the backend adds zero heap allocations per transaction.

use std::any::Any;
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;
use std::sync::Arc;

use crate::corekv::{
    private, Result, RetryAttempt, RetryAttemptError, RetryAttemptValue, RetryOptions, Store, Txn,
};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type StoreFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
#[cfg(target_arch = "wasm32")]
pub(crate) type StoreFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// A [`Store`] that erases the concrete backend behind `Arc<dyn Store>`.
#[derive(Clone)]
pub struct DynStore {
    inner: Arc<dyn Store>,
}

impl DynStore {
    pub fn new(inner: Arc<dyn Store>) -> Self {
        Self { inner }
    }

    pub fn from_store<S>(store: S) -> Self
    where
        S: Store + 'static,
    {
        if let Some(existing) = (&store as &dyn Any).downcast_ref::<Self>() {
            return existing.clone();
        }
        Self {
            inner: Arc::new(store),
        }
    }

    pub fn from_arc<S>(store: Arc<S>) -> Self
    where
        S: Store + 'static,
    {
        if let Some(existing) = (&*store as &dyn Any).downcast_ref::<Self>() {
            return existing.clone();
        }
        Self { inner: store }
    }

    /// Erase `Arc<S>` to `Arc<DynStore>`, preserving the supplied `Arc`
    /// identity when `S` is already `DynStore`.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn into_dyn_arc<S>(store: Arc<S>) -> Arc<Self>
    where
        S: Store + 'static,
    {
        if let Some(existing) = (&store as &dyn Any).downcast_ref::<Arc<Self>>() {
            return existing.clone();
        }
        Arc::new(Self { inner: store })
    }

    /// Downcast the underlying erased backend to a concrete [`Store`] type.
    pub fn downcast_ref<S>(&self) -> Option<&S>
    where
        S: Store + 'static,
    {
        (&*self.inner as &dyn Any).downcast_ref::<S>()
    }

    pub fn inner(&self) -> &Arc<dyn Store> {
        &self.inner
    }

    pub fn into_arc(self) -> Arc<dyn Store> {
        self.inner
    }
}

impl private::Sealed for DynStore {}

impl Store for DynStore {
    fn crdts(&self) -> &crdt::Crdts {
        self.inner.crdts()
    }

    /// Forwards the limit the wrapped store enforces, so a caller never takes a
    /// value the backend refuses.
    fn max_value_size(&self) -> Option<usize> {
        self.inner.max_value_size()
    }

    fn allocate<'life0, 'life1, 'async_trait>(
        &'life0 self,
        key: &'life1 [u8],
        count: u64,
    ) -> StoreFuture<'async_trait, Result<Range<u64>>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.allocate(key, count)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn transaction_stats_handle(&self) -> Option<crate::backends::TransactionStatsHandle> {
        self.inner.transaction_stats_handle()
    }

    fn new_txn<'life0, 'async_trait>(
        &'life0 self,
        readonly: bool,
    ) -> StoreFuture<'async_trait, Result<Box<dyn Txn>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.new_txn(readonly)
    }

    fn new_blocking_txn<'life0, 'async_trait>(
        &'life0 self,
    ) -> StoreFuture<'async_trait, Result<Box<dyn Txn>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.new_blocking_txn()
    }

    fn transact_retry<'life0, 'async_trait>(
        &'life0 self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> StoreFuture<'async_trait, std::result::Result<RetryAttemptValue, RetryAttemptError>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.transact_retry(options, attempt)
    }

    fn close<'life0, 'async_trait>(&'life0 self) -> StoreFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::RegolithStore;

    #[test]
    fn into_dyn_arc_preserves_existing_arc_identity() {
        let regolith = Arc::new(RegolithStore::in_memory().unwrap());
        let first = DynStore::into_dyn_arc(regolith);
        let second = DynStore::into_dyn_arc(first.clone());
        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.downcast_ref::<RegolithStore>().is_some());
    }

    #[test]
    fn from_store_and_from_arc_do_not_double_wrap() {
        let regolith = Arc::new(RegolithStore::in_memory().unwrap());
        let dyn_store = DynStore::from_arc(regolith);
        let rewrapped = DynStore::from_store(dyn_store.clone());
        assert!(Arc::ptr_eq(dyn_store.inner(), rewrapped.inner()));
        assert!(rewrapped.downcast_ref::<RegolithStore>().is_some());
    }
}
