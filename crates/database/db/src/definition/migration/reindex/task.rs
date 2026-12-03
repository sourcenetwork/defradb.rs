use std::time::Duration;

use datastore::NamespaceView;
use rapidhash::RapidHashMap;
use storage::corekv::{OnCommit, Store};

use crate::error::{Error, Result};
use crate::DB;

#[derive(Default)]
pub(crate) struct ReindexBackoff(RapidHashMap<String, u128>);

impl ReindexBackoff {
    fn tick(&mut self) {
        self.0.retain(|_, remaining| {
            *remaining -= 1;
            *remaining != 0
        });
    }

    fn record(&mut self, collection_id: String, error: &Error, sweep: Duration) {
        let ticks = if matches!(error, Error::ReindexUniqueViolation { .. }) {
            Duration::from_secs(60)
                .as_nanos()
                .div_ceil(sweep.as_nanos().max(1))
                + 1
        } else {
            1
        };
        self.0.insert(collection_id, ticks);
    }
}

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

    pub(crate) async fn take_reindex_turns(
        &self,
        backoff: &mut ReindexBackoff,
        sweep: bool,
    ) -> Vec<String> {
        let requested = self.deferred_drains.take_reindexes();
        let collections = if sweep {
            backoff.tick();
            match self.owed_reindexes().await {
                Ok(collections) => collections,
                Err(error) => {
                    tracing::warn!(%error, "Owed reindexes could not be read; the next sweep retries");
                    requested
                }
            }
        } else {
            requested
        };
        collections
            .into_iter()
            .filter(|collection_id| !backoff.0.contains_key(collection_id))
            .collect()
    }

    pub(crate) async fn settle_requested_reindex(
        &self,
        backoff: &mut ReindexBackoff,
        collection_id: String,
    ) {
        if let Err(error) = self.settle_owed_reindex(&collection_id, false, None).await {
            tracing::warn!(%collection_id, %error, "Post-commit reindex failed; maintenance retries durable debt after backoff");
            backoff.record(collection_id, &error, self.options().deferred_index_sweep());
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/definition/reindex_commit.rs"]
mod tests;
