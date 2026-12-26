//! What a stream's per-result checks run as: the peer's token, never the node.

use std::sync::Arc;

use acp::nac::NodePermission;
use db::stream::delivery::{
    DeliveryCollections, DeliveryQuery, DocumentVisibility, EventVisibility,
};
use defra_core::thread_bounds::MaybeBoxFuture;
use defra_core::RequestContext;
use query::executor::{QueryExecutor, QueryRequest, QueryResponse};

/// The node's collections. The cache answers on the network edge; what it does
/// not hold is read from the store on the pool.
pub(super) struct NodeCollections(pub(super) Arc<db::DB>);

#[async_trait::async_trait]
impl DeliveryCollections for NodeCollections {
    async fn find_collection_by_name(
        &self,
        name: &str,
    ) -> db::Result<Option<schema::CollectionVersion>> {
        if let Some(collection) = self.0.get_collection(name)? {
            return Ok(Some(collection.schema().clone()));
        }
        let (database, name) = (Arc::clone(&self.0), name.to_owned());
        let target = workers::Target::LeastLoaded;
        let found = workers::run_on(self.0.pool(), target, move || async move {
            database.find_collection_by_name_full(&name).await
        })
        .await??;
        Ok(found.map(|collection| collection.schema().clone()))
    }

    async fn find_collection_by_id(
        &self,
        collection_id: &str,
    ) -> db::Result<Option<schema::CollectionVersion>> {
        let found = self.0.find_collection_by_id(collection_id)?;
        Ok(found.map(|collection| collection.schema().clone()))
    }

    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> db::Result<Option<schema::CollectionVersion>> {
        let (database, version_id) = (Arc::clone(&self.0), version_id.to_owned());
        let target = workers::Target::LeastLoaded;
        let found = workers::run_on(self.0.pool(), target, move || async move {
            database
                .get_collection_by_version_id_full(&version_id)
                .await
        })
        .await??;
        Ok(found.map(|collection| collection.schema().clone()))
    }
}

/// Runs the queries of a stream. Each request carries the token's marked
/// context: the queries run as its identity, require node access control,
/// and never sign.
pub(super) struct PeerQueries {
    pub(super) executor: Arc<dyn QueryExecutor>,
}

impl DeliveryQuery for PeerQueries {
    fn run(&self, request: QueryRequest) -> MaybeBoxFuture<'_, QueryResponse> {
        Box::pin(query::autocommit::execute(self.executor.as_ref(), request))
    }
}

/// What the peer may see of the event stream, asked again for every event.
pub(super) struct PeerEvents {
    pub(super) database: Arc<db::DB>,
    pub(super) context: RequestContext,
    pub(super) documents: DocumentVisibility<PeerQueries, NodeCollections>,
}

impl EventVisibility for PeerEvents {
    fn can_observe<'call>(
        &'call self,
        collection_id: &'call str,
        doc_id: &'call str,
    ) -> MaybeBoxFuture<'call, bool> {
        self.documents.can_observe(collection_id, doc_id)
    }

    fn can_observe_node<'call>(
        &'call self,
        permission: NodePermission,
    ) -> MaybeBoxFuture<'call, bool> {
        Box::pin(async move {
            self.context.authorization_valid_now()
                && self
                    .database
                    .check_node_access_as(&self.context, permission)
                    .await
                    .is_ok()
        })
    }

    fn replicator_details_visible<'call>(&'call self) -> MaybeBoxFuture<'call, bool> {
        self.can_observe_node(NodePermission::P2pReplicatorList)
    }
}

#[cfg(test)]
mod tests {
    use query::executor::QueryExecutor;
    use query::TransactionHandle;

    use super::*;

    struct NoQueries;

    #[async_trait::async_trait]
    impl QueryExecutor for NoQueries {
        fn abandon_txn(&self, _: &RequestContext, _: &TransactionHandle) {}

        async fn execute(&self, _: QueryRequest) -> QueryResponse {
            unreachable!("a node event asks no query")
        }

        async fn execute_in_txn(&self, _: QueryRequest, _: &TransactionHandle) -> QueryResponse {
            unreachable!("a node event asks no query")
        }

        async fn begin_txn(&self, _: bool) -> query::Result<TransactionHandle> {
            unreachable!("a node event asks no query")
        }

        async fn commit_txn(&self, _: &TransactionHandle) -> query::Result<()> {
            unreachable!("a node event asks no query")
        }

        async fn discard_txn(&self, _: &TransactionHandle) -> query::Result<()> {
            unreachable!("a node event asks no query")
        }

        async fn schema(&self) -> query::Result<String> {
            unreachable!("a node event asks no query")
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
    fn a_node_event_is_not_shown_once_the_token_expired() {
        edge::testing::edge()
            .block_on(async {
                let store = storage::RegolithStore::in_memory().unwrap();
                let database = Arc::new(db::DB::new(store).unwrap());
                let seen = |expiration| {
                    let context =
                        RequestContext::default().with_authorization_expiration(Some(expiration));
                    let events = PeerEvents {
                        database: database.clone(),
                        documents: DocumentVisibility::new(
                            PeerQueries {
                                executor: Arc::new(NoQueries),
                            },
                            None,
                            None,
                            context.clone(),
                            false,
                        ),
                        context,
                    };
                    async move { events.can_observe_node(NodePermission::P2pPeerInfo).await }
                };
                assert!(seen(u64::MAX).await);
                assert!(!seen(1).await);
            })
            .unwrap()
    }
}
