use datastore::NamespaceView;
use rapidhash::RapidHashSet;
use storage::corekv::{OnCommit, Store};

use crate::error::{Error, Result};
use crate::DB;

impl<S> DB<S>
where
    S: Store,
{
    pub(crate) async fn queue_reindex_after_commit(
        &self,
        systemstore: &NamespaceView,
        collection_id: &str,
    ) -> Result<()> {
        let requests = self.deferred_drains.clone();
        let collection_id = collection_id.to_owned();
        systemstore
            .on_commit(OnCommit::Sync(Box::new(move || {
                requests.request_reindex(collection_id);
            })))
            .await
            .map_err(Error::Storage)
    }

    pub(crate) async fn settle_requested_reindexes(
        &self,
        failures: &mut RapidHashSet<String>,
        sweep: bool,
    ) {
        let requested = self.deferred_drains.take_reindexes();
        let collections = if sweep {
            failures.clear();
            match self.owed_reindexes().await {
                Ok(collections) => collections,
                Err(error) => {
                    tracing::warn!(%error, "Owed reindexes could not be read; the next sweep retries");
                    return;
                }
            }
        } else {
            requested
        };
        for collection_id in collections {
            if failures.contains(&collection_id) {
                continue;
            }
            if let Err(error) = self.settle_owed_reindex(&collection_id).await {
                tracing::warn!(%collection_id, %error, "Post-commit reindex failed; the next sweep retries durable debt");
                failures.insert(collection_id);
            }
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/definition/reindex_commit.rs"]
mod tests;
