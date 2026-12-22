//! Type-erased [`Blockstore`] wrapper.
//!
//! Erasing the concrete blockstore at construction time collapses the
//! per-blockstore monomorphization fan-out (merge handler, P2P sync stack,
//! adapters) into a single `DynBlockstore` copy-set. `impl Blockstore for
//! DynBlockstore` forwards the inner `Pin<Box<dyn Future>>` directly without
//! an intermediate `async_trait` wrapper, so erasing the blockstore adds zero
//! heap allocations per call.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use cid::Cid;

use crate::{Blockstore, Result};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type BlockstoreFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
#[cfg(target_arch = "wasm32")]
pub(crate) type BlockstoreFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// A [`Blockstore`] that erases the concrete implementation behind
/// `Arc<dyn Blockstore>`.
#[derive(Clone)]
pub struct DynBlockstore {
    inner: Arc<dyn Blockstore>,
}

impl DynBlockstore {
    /// Wrap an `Arc<dyn Blockstore>`, avoiding double-wrapping when `inner` is
    /// already a [`DynBlockstore`].
    pub fn new(inner: Arc<dyn Blockstore>) -> Self {
        if let Some(existing) = (&*inner as &dyn Any).downcast_ref::<Self>() {
            return existing.clone();
        }
        Self { inner }
    }

    /// Erase a concrete [`Blockstore`] value without double-wrapping an
    /// existing [`DynBlockstore`].
    pub fn from_blockstore<B>(blockstore: B) -> Self
    where
        B: Blockstore + 'static,
    {
        if let Some(existing) = (&blockstore as &dyn Any).downcast_ref::<Self>() {
            return existing.clone();
        }
        Self {
            inner: Arc::new(blockstore),
        }
    }

    /// Erase an `Arc<B>` without double-wrapping an existing [`DynBlockstore`].
    pub fn from_arc<B>(blockstore: Arc<B>) -> Self
    where
        B: Blockstore + 'static,
    {
        if let Some(existing) = (&*blockstore as &dyn Any).downcast_ref::<Self>() {
            return existing.clone();
        }
        Self { inner: blockstore }
    }

    /// Erase `Arc<B>` to `Arc<DynBlockstore>`, preserving the supplied `Arc`
    /// identity when `B` is already `DynBlockstore`.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn into_dyn_arc<B>(blockstore: Arc<B>) -> Arc<Self>
    where
        B: Blockstore + 'static,
    {
        if let Some(existing) = (&blockstore as &dyn Any).downcast_ref::<Arc<Self>>() {
            return existing.clone();
        }
        Arc::new(Self { inner: blockstore })
    }

    /// Downcast the underlying erased blockstore to a concrete [`Blockstore`] type.
    pub fn downcast_ref<B>(&self) -> Option<&B>
    where
        B: Blockstore + 'static,
    {
        (&*self.inner as &dyn Any).downcast_ref::<B>()
    }

    /// Borrow the underlying erased `Arc<dyn Blockstore>`.
    pub fn inner(&self) -> &Arc<dyn Blockstore> {
        &self.inner
    }

    /// Unwrap into the underlying `Arc<dyn Blockstore>`.
    pub fn into_arc(self) -> Arc<dyn Blockstore> {
        self.inner
    }
}

// Every trait method—including defaulted methods (`has_many`,
// `mark_batch_as_merged`)—must forward to `self.inner` so inner overrides are
// never bypassed.
impl Blockstore for DynBlockstore {
    fn get<'life0, 'life1, 'async_trait>(
        &'life0 self,
        cid: &'life1 Cid,
    ) -> BlockstoreFuture<'async_trait, Result<Option<Bytes>>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.get(cid)
    }

    fn put<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        cid: &'life1 Cid,
        data: &'life2 [u8],
    ) -> BlockstoreFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.put(cid, data)
    }

    fn put_many<'life0, 'life1, 'life2, 'life3, 'async_trait>(
        &'life0 self,
        blocks: &'life1 [(&'life2 Cid, &'life3 [u8])],
    ) -> BlockstoreFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        'life3: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.put_many(blocks)
    }

    fn has<'life0, 'life1, 'async_trait>(
        &'life0 self,
        cid: &'life1 Cid,
    ) -> BlockstoreFuture<'async_trait, Result<bool>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.has(cid)
    }

    fn has_many<'life0, 'life1, 'async_trait>(
        &'life0 self,
        cids: &'life1 [Cid],
    ) -> BlockstoreFuture<'async_trait, Result<Vec<bool>>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.has_many(cids)
    }

    fn delete<'life0, 'life1, 'async_trait>(
        &'life0 self,
        cid: &'life1 Cid,
    ) -> BlockstoreFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.delete(cid)
    }

    fn get_size<'life0, 'life1, 'async_trait>(
        &'life0 self,
        cid: &'life1 Cid,
    ) -> BlockstoreFuture<'async_trait, Result<Option<usize>>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.get_size(cid)
    }

    fn all_cids<'life0, 'async_trait>(
        &'life0 self,
    ) -> BlockstoreFuture<'async_trait, Result<Vec<Cid>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.all_cids()
    }

    fn hash_on_read(&self, enabled: bool) {
        self.inner.hash_on_read(enabled)
    }

    fn is_merged<'life0, 'life1, 'async_trait>(
        &'life0 self,
        cid: &'life1 Cid,
    ) -> BlockstoreFuture<'async_trait, Result<bool>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.is_merged(cid)
    }

    fn mark_as_merged<'life0, 'life1, 'async_trait>(
        &'life0 self,
        cid: &'life1 Cid,
    ) -> BlockstoreFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.mark_as_merged(cid)
    }

    fn mark_batch_as_merged<'life0, 'life1, 'async_trait>(
        &'life0 self,
        cids: &'life1 [Cid],
    ) -> BlockstoreFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.mark_batch_as_merged(cids)
    }

    fn get_unmerged<'life0, 'async_trait>(
        &'life0 self,
    ) -> BlockstoreFuture<'async_trait, Result<Vec<Cid>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.get_unmerged()
    }
}

#[cfg(test)]
#[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use multihash_codetable::{Code, MultihashDigest};
    use storage::RegolithStore;

    use super::*;
    use crate::{DefraBlockstore, Error};

    fn cid_for(data: &[u8]) -> Cid {
        Cid::new_v1(0x71, Code::Sha2_256.digest(data))
    }

    struct OverrideSpy {
        has_many_calls: AtomicUsize,
        mark_batch_calls: AtomicUsize,
    }

    impl OverrideSpy {
        fn new() -> Self {
            Self {
                has_many_calls: AtomicUsize::new(0),
                mark_batch_calls: AtomicUsize::new(0),
            }
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl Blockstore for OverrideSpy {
        async fn get(&self, _cid: &Cid) -> Result<Option<Bytes>> {
            Ok(None)
        }
        async fn put(&self, _cid: &Cid, _data: &[u8]) -> Result<()> {
            Ok(())
        }
        async fn put_many(&self, _blocks: &[(&Cid, &[u8])]) -> Result<()> {
            Ok(())
        }
        async fn has(&self, _cid: &Cid) -> Result<bool> {
            Ok(false)
        }
        async fn has_many(&self, cids: &[Cid]) -> Result<Vec<bool>> {
            self.has_many_calls.fetch_add(1, Ordering::Relaxed);
            Ok(vec![true; cids.len()])
        }
        async fn delete(&self, _cid: &Cid) -> Result<()> {
            Ok(())
        }
        async fn get_size(&self, _cid: &Cid) -> Result<Option<usize>> {
            Ok(None)
        }
        async fn all_cids(&self) -> Result<Vec<Cid>> {
            Ok(Vec::new())
        }
        fn hash_on_read(&self, _enabled: bool) {}
        async fn is_merged(&self, _cid: &Cid) -> Result<bool> {
            Ok(false)
        }
        async fn mark_as_merged(&self, _cid: &Cid) -> Result<()> {
            Ok(())
        }
        async fn mark_batch_as_merged(&self, _cids: &[Cid]) -> Result<()> {
            self.mark_batch_calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        async fn get_unmerged(&self) -> Result<Vec<Cid>> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn into_dyn_arc_preserves_existing_arc_identity() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let defra = Arc::new(DefraBlockstore::new(store, false));
        let first = DynBlockstore::into_dyn_arc(defra);
        let second = DynBlockstore::into_dyn_arc(first.clone());
        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.downcast_ref::<DefraBlockstore>().is_some());
        assert!(first.downcast_ref::<OverrideSpy>().is_none());
    }

    #[test]
    fn from_blockstore_from_arc_and_new_do_not_double_wrap() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let defra = Arc::new(DefraBlockstore::new(store, false));
        let dyn_blockstore = DynBlockstore::from_arc(defra);
        let rewrapped_val = DynBlockstore::from_blockstore(dyn_blockstore.clone());
        let rewrapped_arc = DynBlockstore::from_arc(Arc::new(dyn_blockstore.clone()));
        let rewrapped_new = DynBlockstore::new(Arc::new(dyn_blockstore.clone()));
        assert!(Arc::ptr_eq(dyn_blockstore.inner(), rewrapped_val.inner()));
        assert!(Arc::ptr_eq(dyn_blockstore.inner(), rewrapped_arc.inner()));
        assert!(Arc::ptr_eq(dyn_blockstore.inner(), rewrapped_new.inner()));
        assert!(rewrapped_val.downcast_ref::<DefraBlockstore>().is_some());
        assert!(rewrapped_arc.downcast_ref::<DefraBlockstore>().is_some());
        assert!(rewrapped_new.downcast_ref::<DefraBlockstore>().is_some());
        assert!(rewrapped_arc.downcast_ref::<OverrideSpy>().is_none());
    }

    #[test]
    fn delegates_all_blockstore_methods_and_preserves_default_overrides() {
        futures::executor::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let bs = DynBlockstore::from_blockstore(DefraBlockstore::new(store, true));

            let b1 = b"block-one";
            let b2 = b"block-two";
            let b3 = b"block-three";
            let c1 = cid_for(b1);
            let c2 = cid_for(b2);
            let c3 = cid_for(b3);

            bs.put(&c1, b1).await.unwrap();
            assert!(bs.has(&c1).await.unwrap());
            assert_eq!(bs.get(&c1).await.unwrap(), Some(Bytes::from_static(b1)));
            assert_eq!(bs.get_size(&c1).await.unwrap(), Some(b1.len()));

            bs.put_many(&[(&c2, b2.as_slice()), (&c3, b3.as_slice())])
                .await
                .unwrap();
            assert_eq!(bs.has_many(&[c1, c2, c3]).await.unwrap(), vec![true; 3]);
            assert_eq!(bs.all_cids().await.unwrap().len(), 3);

            assert!(!bs.is_merged(&c1).await.unwrap());
            assert_eq!(bs.get_unmerged().await.unwrap().len(), 3);
            bs.mark_as_merged(&c1).await.unwrap();
            assert!(bs.is_merged(&c1).await.unwrap());
            bs.mark_batch_as_merged(&[c2, c3]).await.unwrap();
            assert!(bs.is_merged(&c2).await.unwrap());
            assert!(bs.is_merged(&c3).await.unwrap());
            assert!(bs.get_unmerged().await.unwrap().is_empty());

            // Corrupt payload under c1's CID triggers hash mismatch once hash_on_read is enabled.
            let bad_cid = cid_for(b"expected");
            bs.put(&bad_cid, b"corrupted").await.unwrap();
            bs.hash_on_read(true);
            assert!(matches!(
                bs.get(&bad_cid).await,
                Err(Error::HashMismatch { .. })
            ));
            bs.hash_on_read(false);
            assert_eq!(
                bs.get(&bad_cid).await.unwrap(),
                Some(Bytes::from_static(b"corrupted"))
            );

            bs.delete(&bad_cid).await.unwrap();
            assert!(!bs.has(&bad_cid).await.unwrap());

            // Verify defaulted methods forward to inner overrides instead of trait defaults.
            let spy = Arc::new(OverrideSpy::new());
            let dyn_spy = DynBlockstore::from_arc(Arc::clone(&spy));
            assert_eq!(dyn_spy.has_many(&[c1, c2]).await.unwrap(), vec![true, true]);
            dyn_spy.mark_batch_as_merged(&[c1, c2]).await.unwrap();
            assert_eq!(spy.has_many_calls.load(Ordering::Relaxed), 1);
            assert_eq!(spy.mark_batch_calls.load(Ordering::Relaxed), 1);
        });
    }
}
