//! A test-only [`Store`] decorator whose engine-retried attempts can each see
//! a competitor commit one raw key after the attempt ran and before it
//! commits, so the attempt conflicts and the engine runs it again.

use async_trait::async_trait;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use storage::corekv::{
    private::Sealed, Result as KvResult, RetryAttempt, RetryAttemptError, RetryAttemptFn,
    RetryAttemptFuture, RetryAttemptValue, RetryOptions, RetryTxn, Store, Txn,
};
use storage::namespace::Namespace;
use storage::RegolithStore;

/// The raw key and value a competitor commits.
pub type CompetingWrite = Arc<regolith::sync::Atom<Option<(Vec<u8>, Vec<u8>)>>>;

/// A store whose next `owed` retry attempts each see a competitor commit
/// `write` after the attempt ran and before it commits. `attempts` counts
/// every attempt, the ones that end early included.
pub struct CompetingStore {
    pub inner: Arc<RegolithStore>,
    pub write: CompetingWrite,
    pub owed: Arc<AtomicUsize>,
    pub attempts: Arc<AtomicUsize>,
}

impl CompetingStore {
    /// A store over `inner`, and a handle to the same controls.
    pub fn over(inner: Arc<RegolithStore>) -> (Self, Self) {
        let control = Self {
            inner,
            write: Arc::new(regolith::sync::Atom::new(None)),
            owed: Arc::new(AtomicUsize::new(0)),
            attempts: Arc::new(AtomicUsize::new(0)),
        };
        let store = Self {
            inner: Arc::clone(&control.inner),
            write: Arc::clone(&control.write),
            owed: Arc::clone(&control.owed),
            attempts: Arc::clone(&control.attempts),
        };
        (store, control)
    }
}

impl Sealed for CompetingStore {}

#[async_trait]
impl Store for CompetingStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> KvResult<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, RetryAttemptError> {
        let wrapped = Box::new(Competing {
            inner: attempt,
            store: Arc::clone(&self.inner),
            write: Arc::clone(&self.write),
            owed: Arc::clone(&self.owed),
            attempts: Arc::clone(&self.attempts),
        });
        self.inner.transact_retry(options, wrapped).await
    }

    async fn close(&self) -> KvResult<()> {
        self.inner.close().await
    }
}

struct Competing {
    inner: RetryAttempt,
    store: Arc<RegolithStore>,
    write: CompetingWrite,
    owed: Arc<AtomicUsize>,
    attempts: Arc<AtomicUsize>,
}

impl RetryAttemptFn for Competing {
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            let output = self.inner.run(retry).await?;
            let owed = self
                .owed
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok();
            let write = (*self.write.load()).clone();
            if let (true, Some((key, value))) = (owed, write) {
                let mut competitor = self.store.new_txn(false).await?;
                competitor.set(&key, &value).await?;
                competitor.commit().await?;
            }
            Ok(output)
        })
    }
}

/// `key` as the raw store holds it under `namespace`.
pub fn namespaced(namespace: Namespace, key: &[u8]) -> Vec<u8> {
    let mut raw = vec![namespace.prefix()];
    raw.extend_from_slice(key);
    raw
}
