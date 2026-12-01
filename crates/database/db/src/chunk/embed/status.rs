//! How many chunks of a collection still wait for their vectors.

use datastore::NamespaceView;
use defra_core::RequestContext;
use rapidhash::RapidHashSet;
use serde::{Deserialize, Serialize};
use storage::corekv::Store;
use storage::keys::chunk_embed_log;

use super::plan::without_vector;
use crate::database::DB;
use crate::error::{Error, Result};
use crate::owed::{first_page, waiting, Failing};

/// How many chunks the count reads before it lets the core's other tasks run.
const YIELD_EVERY: u32 = 256;

/// How a collection's embeddings stand on this node.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingStatus {
    /// Live chunks this node owes a vector.
    pub pending: u64,
    /// Those whose last try failed.
    pub failing: u64,
    /// Why one of them failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// [`Self::embedding_status_as`] in [`RequestContext::ambient`].
    pub async fn embedding_status(&self, name: &str) -> Result<EmbeddingStatus> {
        self.embedding_status_as(&RequestContext::ambient(), name)
            .await
    }

    /// How many chunks of `name` still wait for their vectors, for an identity
    /// that may get the collection.
    pub async fn embedding_status_as(
        &self,
        context: &RequestContext,
        name: &str,
    ) -> Result<EmbeddingStatus> {
        self.check_node_access_as(context, acp::nac::NodePermission::CollectionGet)
            .await?;
        let collection = self
            .get_collection(name)?
            .ok_or_else(|| Error::CollectionNotFound(name.to_string()))?;
        let short_id = collection.resolved_root_id();
        // Read before the count, so a chunk that just got its vector is in neither.
        let failing = self.remote_owed.failing(super::target(short_id));
        let snapshot = self.new_txn(true).await?;
        let read = async {
            let datastore = snapshot.datastore()?;
            let mut live = RapidHashSet::default();
            let mut budget = workers::Budget::new(YIELD_EVERY);
            let owed = waiting(&datastore, &chunk_embed_log(short_id))
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
            for item in owed {
                budget.spend(1).await;
                let chunk = collection.read_stored_hint(&datastore, item).await?;
                if chunk.is_some_and(|chunk| !without_vector(&collection, &chunk).is_empty()) {
                    live.insert(item);
                }
            }
            Ok::<_, Error>(live)
        };
        let read = read.await;
        let _ = snapshot.discard();
        let live = read?;
        let pending = live.len() as u64;
        let (failing, error) = match failing {
            Failing::Nothing => (0, None),
            Failing::Target(error) => (pending, error),
            Failing::Items(items, error) => {
                let failing = items.iter().filter(|item| live.contains(item)).count();
                (failing as u64, error)
            }
        };
        Ok(EmbeddingStatus {
            pending,
            failing,
            error: error.filter(|_| failing > 0),
        })
    }
}

/// Drops the records of the chunk collection `short_id`, deleted in this
/// transaction: nothing lists a deleted collection, so no pass would.
pub(crate) async fn forget(datastore: &NamespaceView, short_id: u32) -> Result<()> {
    let log = chunk_embed_log(short_id);
    let owed = first_page(datastore, &log, usize::MAX)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
    let (Some((first, _)), Some((last, _))) = (owed.first(), owed.last()) else {
        return Ok(());
    };
    datastore
        .truncate_log(&log, *first..=*last)
        .await
        .map_err(Error::Storage)
}
