//! Database-backed collection visibility policy for P2P sync.

use std::sync::Arc;

use p2p::sync::CollectionReplicationPolicy;
use storage::corekv::Store;

/// Reads local-only state from the live collection catalog.
pub struct DbCollectionReplicationPolicy<S: Store + 'static> {
    db: Arc<db::DB<S>>,
}

impl<S: Store + 'static> DbCollectionReplicationPolicy<S> {
    pub fn new(db: Arc<db::DB<S>>) -> Self {
        Self { db }
    }

    pub fn new_arc(db: Arc<db::DB<S>>) -> Arc<dyn CollectionReplicationPolicy> {
        Arc::new(Self::new(db))
    }
}

impl<S: Store + 'static> CollectionReplicationPolicy for DbCollectionReplicationPolicy<S> {
    fn is_local_collection(&self, collection_id: &str) -> bool {
        self.db
            .find_collection_by_id(collection_id)
            .ok()
            .flatten()
            .is_some_and(|collection| collection.schema().is_local)
    }

    fn is_local_collection_version(&self, version_id: &str) -> bool {
        self.db
            .get_collection_by_version_id(version_id)
            .ok()
            .flatten()
            .is_some_and(|collection| collection.schema().is_local)
    }
}
