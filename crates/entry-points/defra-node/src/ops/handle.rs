//! The handles a node operation runs on, cloned out of [`Node`] for the
//! node's own calls.

use std::sync::Arc;

use crate::db_impls::DbSchemaOps;
use crate::Node;

pub(crate) type Database = Arc<db::DB>;

/// What an operation reads and writes, and where it runs.
#[derive(Clone)]
pub(crate) struct NodeOps {
    pub(crate) database: Database,
    pub(crate) txn_registry: Arc<db::DbTransactionRegistry>,
    pub(crate) schema_ops: DbSchemaOps,
    pub(crate) document_acp: Arc<dyn acp::DocumentACP>,
    pool: Option<workers::Pool>,
}

impl NodeOps {
    /// The database's worker pool, when one is running.
    pub(crate) fn pool(&self) -> Option<&workers::Pool> {
        self.pool.as_ref()
    }
}

impl Node {
    /// The handles the node's operations run on.
    pub(crate) fn ops(&self) -> NodeOps {
        NodeOps {
            database: Arc::clone(&self.state().database),
            txn_registry: Arc::clone(&self.state().txn_registry),
            schema_ops: self.state().schema_ops.clone(),
            document_acp: Arc::clone(&self.state().document_acp),
            pool: self.state().pool.clone(),
        }
    }
}
