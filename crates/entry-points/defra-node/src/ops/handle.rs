//! The handles a node operation runs on, cloned out of [`Node`] for the
//! node's own calls.

use std::sync::Arc;

use query::QueryExecutor;

use crate::db_impls::DbSchemaOps;
use crate::{Error, Node, Result};

pub(crate) type Database = Arc<db::DB<storage::RegolithStore>>;

/// What an operation reads and writes, and where it runs.
#[derive(Clone)]
pub(crate) struct NodeOps {
    pub(crate) database: Database,
    pub(crate) txn_registry: Arc<db::DbTransactionRegistry<storage::RegolithStore>>,
    pub(crate) runner: Arc<dyn QueryExecutor>,
    pub(crate) schema_ops: DbSchemaOps,
    pub(crate) document_acp: Arc<dyn acp::DocumentACP>,
    pool: Option<workers::Pool>,
}

impl NodeOps {
    /// Runs `make` on the database's worker pool.
    pub(crate) async fn on_pool<F, Fut, T>(&self, make: F) -> Result<T>
    where
        F: OnPoolCallback<Fut, T> + Send + 'static,
        Fut: std::future::Future<Output = Result<T>> + 'static,
        T: Send + 'static,
    {
        workers::run_on(self.pool.as_ref(), workers::Target::LeastLoaded, make)
            .await
            .map_err(Error::worker_pool_call)?
    }

    /// Runs a document ACP call on the pool: the ACP is the node's own store.
    pub(crate) async fn on_acp<F, Fut, T>(&self, make: F) -> Result<T>
    where
        F: OnPoolCallback<Fut, T> + Send + 'static,
        Fut: std::future::Future<Output = Result<T>> + 'static,
        T: Send + 'static,
    {
        self.on_pool(make).await
    }
}

impl Node {
    /// The handles the node's operations run on.
    pub(crate) fn ops(&self) -> NodeOps {
        NodeOps {
            database: Arc::clone(&self.database),
            txn_registry: Arc::clone(&self.txn_registry),
            runner: Arc::clone(&self.runner),
            schema_ops: self.schema_ops.clone(),
            document_acp: Arc::clone(&self.document_acp),
            pool: self.pool.clone(),
        }
    }
}

pub(crate) trait OnPoolCallback<Fut, T>: FnOnce() -> Fut
where
    Fut: std::future::Future<Output = Result<T>> + 'static,
    T: Send + 'static,
{
}

impl<CallbackImplementation, Fut, T> OnPoolCallback<Fut, T> for CallbackImplementation
where
    Fut: std::future::Future<Output = Result<T>> + 'static,
    T: Send + 'static,
    CallbackImplementation: FnOnce() -> Fut + ?Sized,
{
}
