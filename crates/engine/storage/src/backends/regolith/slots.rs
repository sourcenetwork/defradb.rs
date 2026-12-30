//! The transactions a store has handed out and not yet seen end.
//!
//! `close` waits for them on a [`Latch`] the last one counts down, with a
//! deadline, rather than polling a count. Every transaction holds a
//! [`TxnSlot`] for as long as it lives, its commit and post-commit work
//! included, and gives it back by dropping it, so a slot is returned exactly
//! once on every path.
//!
//! The count and the closing flag are read in opposite orders by `close`
//! and by the transaction that ends last (each writes one, then reads the
//! other, all sequentially consistent), so at least one of them sees the
//! other: either `close` finds nothing open, or the last transaction finds
//! the store closing and opens the latch.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use regolith::sync::Latch;

use crate::corekv::{Error, Result};

pub(super) struct TxnSlots {
    open: AtomicUsize,
    closing: AtomicBool,
    idle: Latch,
}

/// One transaction's place in its store's count, given back on drop.
pub(super) struct TxnSlot(Arc<TxnSlots>);

impl Drop for TxnSlot {
    fn drop(&mut self) {
        if self.0.open.fetch_sub(1, Ordering::SeqCst) == 1 && self.0.closing.load(Ordering::SeqCst)
        {
            self.0.idle.count_down();
        }
    }
}

impl TxnSlots {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            open: AtomicUsize::new(0),
            closing: AtomicBool::new(false),
            idle: Latch::new(1),
        })
    }

    /// A slot for a new transaction, refused once the store is closing.
    pub(super) fn enter(self: &Arc<Self>) -> Result<TxnSlot> {
        if self.is_closing() {
            return Err(Error::DBClosed);
        }
        self.open.fetch_add(1, Ordering::SeqCst);
        let slot = TxnSlot(Arc::clone(self));
        // Closing between the check and the count: the slot handed back
        // here is what `close` may be waiting for.
        if self.is_closing() {
            return Err(Error::DBClosed);
        }
        Ok(slot)
    }

    pub(super) fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    /// Marks the store closing; `false` when it already was.
    pub(super) fn begin_close(&self) -> bool {
        !self.closing.swap(true, Ordering::SeqCst)
    }

    /// Waits within one deadline for transactions and the iterators that
    /// can keep their snapshots pinned after the last transaction ends.
    pub(super) async fn quiesce(
        &self,
        timeout: Duration,
        mut readers: regolith::SnapshotWait,
    ) -> Result<()> {
        let transactions = self.open.load(Ordering::SeqCst) != 0;
        if !transactions && readers.is_ready() {
            return Ok(());
        }
        let drain = async {
            if transactions {
                self.idle.wait().await;
            }
            // Check only after the last transaction can no longer create a scan.
            if !readers.is_ready() {
                (&mut readers).await;
            }
        };
        match workers::timeout(timeout, drain).await {
            Ok(()) => Ok(()),
            Err(workers::Error::TimedOut) => {
                let open = self.open.load(Ordering::SeqCst);
                if open != 0 {
                    return Err(Error::Backend(format!(
                        "closed with {open} transaction(s) still in flight"
                    )));
                }
                Err(Error::Backend(format!(
                    "closed with {} snapshot pin(s) still in flight",
                    readers.pinned()
                )))
            }
            Err(error) => Err(Error::Backend(format!(
                "close could not wait for its transactions: {error}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_taken_while_closing_is_refused_and_given_back() {
        let slots = TxnSlots::new();
        let held = slots.enter().unwrap();
        assert!(slots.begin_close());
        assert!(!slots.begin_close());
        assert!(matches!(slots.enter(), Err(Error::DBClosed)));
        assert_eq!(slots.open.load(Ordering::SeqCst), 1);
        assert!(!slots.idle.is_set());
        drop(held);
        assert!(slots.idle.is_set());
    }

    #[test]
    fn slots_given_back_before_close_leave_the_latch_shut() {
        let slots = TxnSlots::new();
        drop(slots.enter().unwrap());
        assert!(!slots.idle.is_set());
        assert!(slots.begin_close());
        assert_eq!(slots.open.load(Ordering::SeqCst), 0);
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;
    use crate::backends::{RegolithStore, RegolithStoreOptions};
    use crate::corekv::Store;
    #[cfg(not(target_arch = "wasm32"))]
    use crate::corekv::{IterOptions, Iterator, Txn};
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll, Wake, Waker};

    #[derive(Default)]
    struct CountingWaker(AtomicUsize);
    impl Wake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// The transaction that ends last wakes `close`; nothing polls a clock.
    #[test]
    fn close_is_woken_by_the_last_transaction_that_ends() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let reader = store.new_txn(true).await.unwrap();
            let mut writer = store.new_txn(false).await.unwrap();
            writer.set(b"key", b"value").await.unwrap();
            let counter = Arc::new(CountingWaker::default());
            let waker = Waker::from(Arc::clone(&counter));
            let mut cx = Context::from_waker(&waker);
            let mut close = Box::pin(store.close());
            assert!(close.as_mut().poll(&mut cx).is_pending());
            assert!(matches!(store.new_txn(false).await, Err(Error::DBClosed)));

            drop(reader);
            assert_eq!(counter.0.load(Ordering::SeqCst), 0);
            writer.commit().await.unwrap();
            assert_eq!(counter.0.load(Ordering::SeqCst), 1);
            assert!(matches!(close.as_mut().poll(&mut cx), Poll::Ready(Ok(()))));
        })
        .unwrap()
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn flushed_scan(
        path: &std::path::Path,
        close_timeout: Duration,
    ) -> (RegolithStore, Box<dyn Txn>, Box<dyn Iterator>) {
        let mut options = RegolithStoreOptions::new();
        options.close_timeout = close_timeout;
        let store = RegolithStore::open_with_options(path, options).unwrap();
        let mut writer = store.new_txn(false).await.unwrap();
        writer.set(b"key", b"value").await.unwrap();
        writer.commit().await.unwrap();
        store.engine().db().flush().unwrap();

        let reader = store.new_txn(true).await.unwrap();
        let scan = reader.iterator(IterOptions::new()).await.unwrap();
        (store, reader, scan)
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[mantra_macros::req_test("defra.node_options.snapshot_drain")]
    fn live_iterator_holds_the_close_open() {
        workers::block_on_timeout(
            async {
                let dir = tempfile::tempdir().unwrap();
                let (store, reader, mut scan) =
                    flushed_scan(&dir.path().join("held"), Duration::from_secs(30)).await;
                reader.discard();
                assert!(store.int_property("regolith.num-snapshots").unwrap() > 0);

                let mut close = store.close();
                assert!(futures::poll!(&mut close).is_pending());
                assert!(matches!(store.new_txn(true).await, Err(Error::DBClosed)));
                let pair = scan.next().await.unwrap().unwrap();
                assert_eq!(pair.key_bytes(), b"key");
                assert_eq!(pair.value_bytes(), b"value");
                drop(pair);
                drop(scan);
                close.await.unwrap();
                assert_eq!(store.int_property("regolith.num-snapshots"), Some(0));

                let (store, reader, scan) =
                    flushed_scan(&dir.path().join("released"), Duration::from_millis(20)).await;
                drop(scan);
                reader.discard();
                assert_eq!(store.int_property("regolith.num-snapshots"), Some(0));
                store.close().await.unwrap();
            },
            Duration::from_secs(5),
        )
        .unwrap()
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[mantra_macros::req_test("defra.node_options.snapshot_drain")]
    fn iterator_deadline_reports_pinned_readers() {
        workers::block_on_timeout(
            async {
                let dir = tempfile::tempdir().unwrap();
                let (store, reader, scan) =
                    flushed_scan(dir.path(), Duration::from_millis(20)).await;
                reader.discard();
                assert!(store.int_property("regolith.num-snapshots").unwrap() > 0);

                let mut close = store.close();
                assert!(futures::poll!(&mut close).is_pending());
                let error = close.await.unwrap_err();
                assert!(error.to_string().contains("snapshot"), "{error}");
                assert!(store.int_property("regolith.num-snapshots").unwrap() > 0);
                drop(scan);
                assert_eq!(store.int_property("regolith.num-snapshots"), Some(0));
            },
            Duration::from_secs(5),
        )
        .unwrap()
    }

    #[test]
    fn close_reports_a_transaction_still_open_at_its_deadline() {
        workers::block_on(async {
            let mut options = RegolithStoreOptions::memory();
            options.close_timeout = std::time::Duration::from_millis(20);
            let store = RegolithStore::open_with_options("close-deadline", options).unwrap();
            let held = store.new_txn(false).await.unwrap();
            let error = store.close().await.unwrap_err();
            assert!(error
                .to_string()
                .contains("1 transaction(s) still in flight"));
            drop(held);
        })
        .unwrap()
    }
}
