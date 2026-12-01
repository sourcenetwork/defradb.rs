use std::sync::Arc;

use rapidhash::fast::RandomState;
use regolith::sync::{HopscotchMap, Semaphore};

pub(crate) struct Settlements(HopscotchMap<String, Arc<Semaphore>, RandomState>);

impl Default for Settlements {
    fn default() -> Self {
        Self(HopscotchMap::with_hasher(RandomState::default()))
    }
}

impl Settlements {
    pub(super) fn for_collection(&self, collection: &str) -> Arc<Semaphore> {
        self.0.get(collection).unwrap_or_else(|| {
            self.0
                .get_or_insert(collection.to_owned(), Arc::new(Semaphore::new(1)))
        })
    }
}
