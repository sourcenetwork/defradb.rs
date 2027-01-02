use crate::corekv::{Result, Store, Txn};
use crate::dyn_store::{DynStore, StoreFuture};
use std::ops::Range;
use std::sync::Arc;

/// RootStore wraps a backend store and provides the foundation for
/// all specialized stores
#[derive(Clone)]
pub struct RootStore {
    store: DynStore,
}

impl RootStore {
    /// Create a new RootStore
    pub fn new<S>(store: Arc<S>) -> Self
    where
        S: Store + 'static,
    {
        Self {
            store: DynStore::from_arc(store),
        }
    }

    /// Get the underlying store
    pub fn inner(&self) -> &DynStore {
        &self.store
    }
}

impl crate::corekv::private::Sealed for RootStore {}

impl Store for RootStore {
    fn crdts(&self) -> &crdt::Crdts {
        self.store.crdts()
    }

    /// Forwards the limit the wrapped store enforces, so a caller never takes a
    /// value the backend refuses.
    fn max_value_size(&self) -> Option<usize> {
        self.store.max_value_size()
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
        self.store.allocate(key, count)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn transaction_stats_handle(&self) -> Option<crate::backends::TransactionStatsHandle> {
        self.store.transaction_stats_handle()
    }

    fn new_txn<'life0, 'async_trait>(
        &'life0 self,
        readonly: bool,
    ) -> StoreFuture<'async_trait, Result<Box<dyn Txn>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.store.new_txn(readonly)
    }

    fn new_blocking_txn<'life0, 'async_trait>(
        &'life0 self,
    ) -> StoreFuture<'async_trait, Result<Box<dyn Txn>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.store.new_blocking_txn()
    }

    fn transact_retry<'life0, 'async_trait>(
        &'life0 self,
        options: crate::corekv::RetryOptions,
        attempt: crate::corekv::RetryAttempt,
    ) -> StoreFuture<
        'async_trait,
        std::result::Result<crate::corekv::RetryAttemptValue, crate::corekv::RetryAttemptError>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.store.transact_retry(options, attempt)
    }

    fn close<'life0, 'async_trait>(&'life0 self) -> StoreFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.store.close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::RegolithStore;
    use bytes::Bytes;

    #[test]
    fn test_rootstore_basic() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let rootstore = RootStore::new(store);

            // Write data
            let mut txn = rootstore.new_txn(false).await.unwrap();
            txn.set(b"key1", b"value1").await.unwrap();
            txn.commit().await.unwrap();

            // Read back
            let txn = rootstore.new_txn(true).await.unwrap();
            let value = txn.get(b"key1").await.unwrap();
            assert_eq!(value, Some(Bytes::from_static(b"value1")));
        })
        .unwrap()
    }

    #[test]
    fn test_rootstore_no_namespace_prefix() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let rootstore = RootStore::new(store);

            // Write with explicit key
            let mut txn = rootstore.new_txn(false).await.unwrap();
            txn.set(b"d/key1", b"value1").await.unwrap();
            txn.commit().await.unwrap();

            // Read back with same key - no automatic prefixing
            let txn = rootstore.new_txn(true).await.unwrap();
            let value = txn.get(b"d/key1").await.unwrap();
            assert_eq!(value, Some(Bytes::from_static(b"value1")));

            // Different prefix is different key
            let value = txn.get(b"b/key1").await.unwrap();
            assert_eq!(value, None);
        })
        .unwrap()
    }
}
