//! Fail action-outcome observation after a store reports an uncertain commit:
//! the next read of one key family (an action status or a view cleanup
//! obligation) fails.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use storage::corekv::{
    private::Sealed, BeforeCommit, IterOptions, Iterator, OnAbort, OnCommit, Reader, Result,
    RetryAttempt, RetryAttemptError, RetryAttemptValue, RetryOptions, Store, Txn, Writer,
};
use storage::keys::systemstore::ActionStatusKey;

/// The key family whose next read fails once a commit answers indeterminate.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReadFamily {
    /// The action status records (`s` + [`ActionStatusKey::prefix`]).
    ActionStatus,
    /// The standalone view cleanup obligations (`s/view-outcome/cleanup/`).
    ViewCleanup,
}

impl ReadFamily {
    fn holds(self, key: &[u8]) -> bool {
        let Some(key) = key.strip_prefix(b"s") else {
            return false;
        };
        match self {
            Self::ActionStatus => key.starts_with(&ActionStatusKey::prefix()),
            Self::ViewCleanup => key.starts_with(b"/view-outcome/cleanup/"),
        }
    }
}

#[derive(Default)]
struct Fault {
    armed: AtomicBool,
    injected: AtomicUsize,
    reconcile_armed: AtomicBool,
    reconcile_injected: AtomicUsize,
}

pub struct StatusReadFailure<S>
where
    S: Store,
{
    inner: Arc<S>,
    fault: Arc<Fault>,
    family: ReadFamily,
    fail_status_read: bool,
    fail_reconcile: bool,
}

impl<S> StatusReadFailure<S>
where
    S: Store,
{
    pub fn new(inner: Arc<S>) -> Self {
        Self {
            inner,
            fault: Arc::default(),
            family: ReadFamily::ActionStatus,
            fail_status_read: true,
            fail_reconcile: false,
        }
    }

    pub fn without_read_failure(inner: Arc<S>) -> Self {
        Self {
            inner,
            fault: Arc::default(),
            family: ReadFamily::ActionStatus,
            fail_status_read: false,
            fail_reconcile: false,
        }
    }

    pub fn with_reconcile_failure(inner: Arc<S>) -> Self {
        Self {
            fail_reconcile: true,
            ..Self::new(inner)
        }
    }

    /// Fails reads of `family` instead of the action status records.
    pub fn failing_reads_of(self, family: ReadFamily) -> Self {
        Self { family, ..self }
    }

    pub fn injected(&self) -> usize {
        self.fault.injected.load(Ordering::SeqCst)
    }

    pub fn reconcile_injected(&self) -> usize {
        self.fault.reconcile_injected.load(Ordering::SeqCst)
    }
}

impl<S> Sealed for StatusReadFailure<S> where S: Store {}

#[async_trait]
impl<S> Store for StatusReadFailure<S>
where
    S: Store,
{
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> Result<Box<dyn Txn>> {
        Ok(Box::new(StatusReadTxn {
            inner: self.inner.new_txn(readonly).await?,
            fault: self.fault.clone(),
            family: self.family,
        }))
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, RetryAttemptError> {
        if self.fail_reconcile && self.fault.reconcile_armed.swap(false, Ordering::SeqCst) {
            self.fault.reconcile_injected.fetch_add(1, Ordering::SeqCst);
            return Err(RetryAttemptError::Storage(storage::Error::Other(
                "the action reconciliation transaction failed".into(),
            )));
        }
        let outcome = self.inner.transact_retry(options, attempt).await;
        if self.fail_status_read
            && matches!(&outcome, Err(RetryAttemptError::Storage(error))
            if error.commit_outcome() == Some(defra_core::CommitOutcome::Indeterminate))
        {
            self.fault.armed.store(true, Ordering::SeqCst);
        }
        outcome
    }

    async fn close(&self) -> Result<()> {
        self.inner.close().await
    }
}

struct StatusReadTxn {
    inner: Box<dyn Txn>,
    fault: Arc<Fault>,
    family: ReadFamily,
}

impl Sealed for StatusReadTxn {}

#[async_trait]
impl Reader for StatusReadTxn {
    async fn get(&self, key: &[u8]) -> Result<Option<bytes::Bytes>> {
        if self.family.holds(key) && self.fault.armed.swap(false, Ordering::SeqCst) {
            self.fault.injected.fetch_add(1, Ordering::SeqCst);
            self.fault.reconcile_armed.store(true, Ordering::SeqCst);
            return Err(storage::Error::Other("the action state read failed".into()));
        }
        self.inner.get(key).await
    }

    async fn get_parts(&self, key: &[u8], parts: &[u32]) -> Result<Option<bytes::Bytes>> {
        self.inner.get_parts(key, parts).await
    }
    async fn has(&self, key: &[u8]) -> Result<bool> {
        self.inner.has(key).await
    }
    async fn get_size(&self, key: &[u8]) -> Result<Option<usize>> {
        self.inner.get_size(key).await
    }
    async fn iterator(&self, options: IterOptions) -> Result<Box<dyn Iterator>> {
        self.inner.iterator(options).await
    }
}

#[async_trait]
impl Writer for StatusReadTxn {
    async fn merge_shared(&self, key: &[u8], operand: &[u8]) -> Result<()> {
        self.inner.merge_shared(key, operand).await
    }
    async fn append_shared(
        &self,
        log: &storage::corekv::AppendLog,
        entry: &[u8],
        once: Option<&[u8]>,
    ) -> Result<()> {
        self.inner.append_shared(log, entry, once).await
    }
    async fn set_shared(&self, key: &[u8], value: &[u8]) -> Result<()> {
        self.inner.set_shared(key, value).await
    }
    async fn delete_shared(&self, key: &[u8]) -> Result<()> {
        self.inner.delete_shared(key).await
    }
}

#[async_trait]
impl Txn for StatusReadTxn {
    async fn commit(self: Box<Self>) -> Result<()> {
        self.inner.commit().await
    }
    fn set_savepoint(&mut self) -> Result<()> {
        self.inner.set_savepoint()
    }
    fn rollback_to_savepoint(&mut self) -> Result<()> {
        self.inner.rollback_to_savepoint()
    }
    fn release_savepoint(&mut self) -> Result<()> {
        self.inner.release_savepoint()
    }
    fn discard(self: Box<Self>) {
        self.inner.discard();
    }
    fn on_commit(&mut self, callback: OnCommit) -> Result<()> {
        self.inner.on_commit(callback)
    }
    fn on_abort(&mut self, callback: OnAbort) {
        self.inner.on_abort(callback);
    }
    fn before_commit(&mut self, callback: BeforeCommit) {
        self.inner.before_commit(callback);
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
    fn is_readonly(&self) -> bool {
        self.inner.is_readonly()
    }
    fn callback_count(&self) -> usize {
        self.inner.callback_count()
    }
}
