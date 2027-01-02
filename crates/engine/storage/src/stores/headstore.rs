use crate::corekv::{Result, Store, Txn};
use crate::namespace::{Namespace, NamespacedStore};
use async_trait::async_trait;
use std::sync::Arc;

/// Headstore provides storage for merkle tree heads and schema definitions
#[derive(Clone)]
pub struct Headstore {
    store: NamespacedStore,
}

impl Headstore {
    /// Create a new Headstore
    pub fn new<S>(store: Arc<S>) -> Self
    where
        S: Store + 'static,
    {
        Self {
            store: NamespacedStore::new(store, Namespace::Headstore),
        }
    }
}

impl crate::corekv::private::Sealed for Headstore {}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Store for Headstore {
    fn crdts(&self) -> &crdt::Crdts {
        self.store.crdts()
    }

    /// Forwards the limit the wrapped store enforces, so a caller never takes a
    /// value the backend refuses.
    fn max_value_size(&self) -> Option<usize> {
        self.store.max_value_size()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> Result<std::ops::Range<u64>> {
        self.store.allocate(key, count).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn transaction_stats_handle(&self) -> Option<crate::backends::TransactionStatsHandle> {
        self.store.transaction_stats_handle()
    }

    async fn new_txn(&self, readonly: bool) -> Result<Box<dyn Txn>> {
        self.store.new_txn(readonly).await
    }

    async fn new_blocking_txn(&self) -> Result<Box<dyn Txn>> {
        self.store.new_blocking_txn().await
    }

    async fn transact_retry(
        &self,
        options: crate::corekv::RetryOptions,
        attempt: crate::corekv::RetryAttempt,
    ) -> std::result::Result<crate::corekv::RetryAttemptValue, crate::corekv::RetryAttemptError>
    {
        self.store.transact_retry(options, attempt).await
    }

    async fn close(&self) -> Result<()> {
        self.store.close().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::RegolithStore;
    use crate::corekv::Key;
    use crate::keys::headstore::HeadstoreDocKey;
    use bytes::Bytes;
    use cid::Cid;
    use std::str::FromStr;

    #[test]
    fn test_headstore_basic() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let headstore = Headstore::new(store);

            let cid = Cid::from_str("bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi")
                .unwrap();
            let key = HeadstoreDocKey::new(1, "field1", cid);

            // Write
            let mut txn = headstore.new_txn(false).await.unwrap();
            txn.set(&key.bytes(), b"head_data").await.unwrap();
            txn.commit().await.unwrap();

            // Read
            let txn = headstore.new_txn(true).await.unwrap();
            let value = txn.get(&key.bytes()).await.unwrap();
            assert_eq!(value, Some(Bytes::from_static(b"head_data")));
        })
        .unwrap()
    }
}
