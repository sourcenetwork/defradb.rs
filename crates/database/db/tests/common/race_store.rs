//! A store that makes the first armed document write lose a race once, so the
//! engine runs that attempt again.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use regolith::sync::{OnceCell, SegQueue};
use storage::corekv::{
    intercept_retry_writes, private::Sealed, RetryAttempt, RetryAttemptError, RetryAttemptFn,
    RetryAttemptFuture, RetryAttemptValue, RetryOptions, RetryTxn, Store, Txn,
};
use storage::RegolithStore;

#[derive(Clone)]
pub struct RaceStore {
    inner: Arc<RegolithStore>,
    pub control: RaceControl,
}

#[derive(Clone, Default)]
pub struct RaceControl {
    pub armed: Arc<AtomicBool>,
    pub raced: Arc<AtomicBool>,
    pub document_attempts: Arc<AtomicUsize>,
    /// The piece and list keys every attempt staged, repeats included.
    pub staged: Arc<SegQueue<Vec<u8>>>,
    /// A write that lands just before the next retried transaction starts.
    pub rival: Arc<SegQueue<Rival>>,
    target: Arc<OnceCell<Vec<u8>>>,
}

/// A write that lands just before the next retried transaction starts.
pub type Rival = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

impl RaceStore {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RegolithStore::in_memory().unwrap()),
            control: RaceControl::default(),
        }
    }
}

impl Sealed for RaceStore {}

#[async_trait]
impl Store for RaceStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> storage::corekv::Result<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, RetryAttemptError> {
        let rival = self.control.rival.pop();
        if let Some(rival) = rival {
            rival.await;
        }
        let control = self.control.clone();
        let busy = Arc::new(AtomicBool::new(false));
        let attempt = {
            let staged = Arc::clone(&control.staged);
            let target = Arc::clone(&control.target);
            let watched = Arc::clone(&busy);
            intercept_retry_writes(
                attempt,
                Arc::new(move |key: &[u8], value: Option<&[u8]>| {
                    if value.is_none() {
                        return Ok(());
                    }
                    match key.first() {
                        Some(b'f') | Some(b'l') => staged.push(key.to_vec()),
                        Some(b'd') => {
                            watched.store(true, Ordering::SeqCst);
                            let _ = target.set(key.to_vec());
                        }
                        _ => {}
                    }
                    Ok(())
                }),
            )
        };
        let raced = RaceAttempt {
            inner: attempt,
            store: Arc::clone(&self.inner),
            control,
            busy,
        };
        self.inner.transact_retry(options, Box::new(raced)).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

struct RaceAttempt {
    inner: RetryAttempt,
    store: Arc<RegolithStore>,
    control: RaceControl,
    busy: Arc<AtomicBool>,
}

impl RetryAttemptFn for RaceAttempt {
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let output = self.inner.run(txn).await?;
            if self.busy.swap(false, Ordering::SeqCst) {
                self.control
                    .document_attempts
                    .fetch_add(1, Ordering::SeqCst);
                if self.control.armed.load(Ordering::SeqCst)
                    && !self.control.raced.swap(true, Ordering::SeqCst)
                {
                    if let Some(key) = self.control.target.get() {
                        let mut winner = self.store.new_txn(false).await?;
                        winner.set(key, b"{}").await?;
                        winner.commit().await?;
                    }
                }
            }
            Ok(output)
        })
    }
}
