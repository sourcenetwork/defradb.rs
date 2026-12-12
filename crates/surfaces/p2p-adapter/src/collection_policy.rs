//! Database-backed collection visibility policy for P2P sync.

use std::sync::Arc;

use async_trait::async_trait;
use p2p::sync::CollectionReplicationPolicy;
use storage::corekv::Store;

/// Reads local-only state from the live collection catalog.
pub struct DbCollectionReplicationPolicy<S>
where
    S: Store + 'static,
{
    db: Arc<db::DB<S>>,
}

impl<S> DbCollectionReplicationPolicy<S>
where
    S: Store + 'static,
{
    pub fn new(db: Arc<db::DB<S>>) -> Self {
        Self { db }
    }

    pub fn new_arc(db: Arc<db::DB<S>>) -> Arc<dyn CollectionReplicationPolicy> {
        Arc::new(Self::new(db))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<S> CollectionReplicationPolicy for DbCollectionReplicationPolicy<S>
where
    S: Store + 'static,
{
    fn is_local_collection(&self, collection_id: &str) -> bool {
        self.db
            .find_collection_by_id(collection_id)
            .ok()
            .flatten()
            .is_some_and(|collection| collection.schema().is_local)
    }

    async fn is_local_collection_version(&self, version_id: &str) -> bool {
        self.db
            .get_collection_by_version_id_full(version_id)
            .await
            .ok()
            .flatten()
            .is_some_and(|collection| collection.schema().is_local)
    }
}
