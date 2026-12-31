//! Where each write's attempt ran: the executor the pool routes to, counting
//! the attempts it gets on a worker apart from those it gets anywhere else.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use query::prepared::{PreparedInputRequest, PreparedMutations};
use query::txn::TransactionHandle;
use query::{QueryExecutor, QueryRequest, QueryResponse};

pub(super) struct Attempts {
    inner: Arc<dyn QueryExecutor>,
    on_pool: AtomicU64,
    off_pool: AtomicU64,
}

#[derive(Clone, Copy)]
pub(super) struct Snapshot {
    pub(super) on_pool: u64,
    pub(super) off_pool: u64,
}

impl Snapshot {
    pub(super) fn since(self, before: Self) -> Self {
        Self {
            on_pool: self.on_pool - before.on_pool,
            off_pool: self.off_pool - before.off_pool,
        }
    }
}

impl Attempts {
    pub(super) fn new(inner: Arc<dyn QueryExecutor>) -> Self {
        Self {
            inner,
            on_pool: AtomicU64::new(0),
            off_pool: AtomicU64::new(0),
        }
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot {
            on_pool: self.on_pool.load(Ordering::Relaxed),
            off_pool: self.off_pool.load(Ordering::Relaxed),
        }
    }
}

#[async_trait::async_trait]
impl QueryExecutor for Attempts {
    async fn prepare_request(
        &self,
        request: &QueryRequest,
    ) -> query::Result<Option<Arc<PreparedMutations>>> {
        self.inner.prepare_request(request).await
    }

    async fn execute_prepared(
        &self,
        request: QueryRequest,
        prepared: Option<Arc<PreparedMutations>>,
    ) -> QueryResponse {
        let ran = if workers::on_worker() {
            &self.on_pool
        } else {
            &self.off_pool
        };
        ran.fetch_add(1, Ordering::Relaxed);
        self.inner.execute_prepared(request, prepared).await
    }

    async fn resolve_retry_input(
        &self,
        request: &QueryRequest,
        prepared: Option<Arc<PreparedMutations>>,
        input: &PreparedInputRequest,
    ) -> query::Result<Option<Arc<PreparedMutations>>> {
        self.inner
            .resolve_retry_input(request, prepared, input)
            .await
    }

    async fn execute(&self, request: QueryRequest) -> QueryResponse {
        self.inner.execute(request).await
    }

    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        handle: &TransactionHandle,
    ) -> QueryResponse {
        self.inner.execute_in_txn(request, handle).await
    }

    async fn begin_txn(&self, readonly: bool) -> query::Result<TransactionHandle> {
        self.inner.begin_txn(readonly).await
    }

    async fn commit_txn(&self, handle: &TransactionHandle) -> query::Result<()> {
        self.inner.commit_txn(handle).await
    }

    async fn discard_txn(&self, handle: &TransactionHandle) -> query::Result<()> {
        self.inner.discard_txn(handle).await
    }

    fn abandon_txn(&self, context: &defra_core::RequestContext, handle: &TransactionHandle) {
        self.inner.abandon_txn(context, handle);
    }

    async fn schema(&self) -> query::Result<String> {
        self.inner.schema().await
    }
}
