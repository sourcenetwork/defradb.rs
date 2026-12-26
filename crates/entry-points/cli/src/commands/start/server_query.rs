//! Query runner initialization helpers for Node startup.

use std::sync::Arc;

use tracing::info;

use super::node::Node;
use crate::config::{Config, DatastoreType};
use crate::error::Result;

pub(super) struct QueryRunnerSetup {
    pub(super) runner: Arc<dyn query::executor::QueryExecutor>,
    pub(super) rest_ops: Arc<dyn query::rest::RestOperations>,
    pub(super) compiled_queries: Option<db::compiled_queries::CompiledQueries>,
    pub(super) registry: Arc<db::DbTransactionRegistry>,
    #[cfg(feature = "postgres")]
    pub(super) collection_provider: Arc<dyn query::CollectionProvider>,
}

impl Node {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn setup_query_runner(
        database: Arc<db::DB>,
        config: &Config,
        document_acp: Arc<dyn acp::DocumentACP>,
        mutator: Arc<dyn query::mutator::DocMutator>,
        txn_broadcaster: Option<Arc<dyn db::event::emission::TxnBroadcaster>>,
        se_transport: Option<Arc<dyn query::SeQueryTransport>>,
    ) -> Result<QueryRunnerSetup> {
        let fetcher = db::LensedAutoCommitFetcher::new(database.clone());
        let registry = Arc::new(
            match txn_broadcaster {
                Some(b) => db::DbTransactionRegistry::with_broadcaster(database.clone(), b),
                None => db::DbTransactionRegistry::new(database.clone()),
            }
            .with_peer_transactions(config.net.p2p_rpc_max_transactions_per_peer),
        );
        let collection_provider: Arc<dyn query::CollectionProvider> =
            db::DbCollectionProvider::new_arc(database.clone());
        info!(
            "Collection provider configured ({} collection(s) available)",
            database.list_collections().map(|c| c.len()).unwrap_or(0)
        );

        let mut query_runner = query::QueryRunner::with_arc_registry_and_provider(
            fetcher,
            collection_provider.clone(),
            registry.clone(),
        )
        .with_mutator(mutator)
        .with_collection_truncator(db::DbCollectionTruncator::new_arc(database.clone()))
        .with_acp(document_acp)
        .with_lens_store(database.lens_store().clone())
        .with_query_timeout(config.api.query_timeout)
        .with_query_limits(query::QueryLimits {
            max_query_depth: config.api.query_max_depth,
            max_query_width: config.api.query_max_width,
            max_filter_depth: config.api.query_max_filter_depth,
            max_fragment_nesting: config.api.query_max_fragment_nesting,
            max_join_rows: config.api.query_max_join_rows,
        })
        .with_introspection_cache(config.api.introspection_cache);

        let compiled_queries = if config.api.compiled_queries {
            let store_dir = match config.datastore.store {
                DatastoreType::Memory => None,
                DatastoreType::Regolith => Some(config.data_path()),
            };
            let at_rest_key = if config.datastore.at_rest_encryption {
                Some(Self::load_encryption_key(config, false)?)
            } else {
                None
            };
            let options = db::compiled_queries::CompiledQueryOptions::for_store(
                store_dir.as_deref(),
                Some(config.api.compiled_query_cache_bytes),
                at_rest_key,
                false,
            )
            .with_sharing(config.api.compiled_query_sharing);
            let handle = db::compiled_queries::CompiledQueries::start(&database, options).await?;
            query_runner = query_runner.with_sagax(handle.runtime().clone());
            Some(handle)
        } else {
            None
        };

        if !config.datastore.no_encryption {
            info!("CRDT delta encryption enabled");
        }

        if let Some(transport) = se_transport {
            info!("Query runner configured with SE remote query transport");
            query_runner = query_runner.with_se_transport(transport);
        }

        let runner = Arc::new(query_runner);
        let rest_ops: Arc<dyn query::rest::RestOperations> =
            Arc::new(query::rest::RestOperationsImpl::new(runner.clone()));
        // GraphQL requests run on the database's worker pool, routed there
        // once at the edge.
        let runner = query::pooled::PooledExecutor::wrap(runner, database.pool());

        Ok(QueryRunnerSetup {
            runner,
            compiled_queries,
            rest_ops,
            registry,
            #[cfg(feature = "postgres")]
            collection_provider,
        })
    }
}
