//! An app read validator that refuses every read of one collection, for a
//! scenario that starts its node with `refuseReads`.

use async_trait::async_trait;
use query::access_hooks::{ReadRequest, ReadValidator};
use schema::CollectionVersion;

pub struct RefusedReads {
    collection: String,
}

impl RefusedReads {
    pub fn new(collection: String) -> Self {
        Self { collection }
    }
}

#[async_trait]
impl ReadValidator for RefusedReads {
    fn governs(&self, collection: &CollectionVersion) -> bool {
        collection.name == self.collection
    }

    async fn may_read(&self, _request: &ReadRequest<'_>) -> Result<bool, String> {
        Ok(false)
    }
}
