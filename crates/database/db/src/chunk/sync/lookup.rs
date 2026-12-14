//! Finds a parent's chunk documents through the `_sourceID` index.

use document::NormalValue;
use query::error::{QueryError, Result};
use rapidhash::{RapidHashMap, RapidHashSet};
use schema::CHUNK_SOURCE_ID_FIELD;
use storage::corekv::Store;
use storage::index::{IndexIterator, RangeIterator};

use datastore::NamespaceView;

use crate::collection::loader::get_collection_with_index_manager_query;
use crate::collection::Collection;
use crate::index::IndexManager;
use crate::txn::DbTxn;

use super::{ChunkCollection, ChunkWrites};

/// A stored chunk of a parent: its short ID and the commit it names.
pub(crate) struct Stored {
    pub(crate) short_id: u64,
    pub(crate) source: Option<String>,
}

/// What [`ChunkCollection::settle`] decides.
#[derive(Default)]
pub(crate) struct Settled {
    /// The chunks to delete.
    pub(crate) delete: Vec<u64>,
    /// The hashes that keep a chunk, so need none made.
    pub(crate) held: RapidHashSet<String>,
    /// The chunks of those hashes that stay.
    pub(crate) kept: Vec<u64>,
}

impl<S> ChunkWrites<'_, S>
where
    S: Store + 'static,
{
    pub(super) async fn open(&self, name: &str) -> Result<ChunkCollection> {
        ChunkCollection::open(self.txn, name).await
    }
}

impl ChunkCollection {
    /// The chunk collection `name`, opened in `txn`.
    pub(crate) async fn open<S>(txn: &DbTxn<S>, name: &str) -> Result<Self>
    where
        S: Store + 'static,
    {
        let (collection, datastore, systemstore, index_manager) =
            get_collection_with_index_manager_query(txn, name).await?;
        Self::new(collection, datastore, systemstore, index_manager)
    }

    pub(crate) fn new(
        collection: Collection,
        datastore: NamespaceView,
        systemstore: NamespaceView,
        index_manager: IndexManager,
    ) -> Result<Self> {
        let index_name = collection
            .schema()
            .indexes
            .iter()
            .find(|index| {
                index
                    .fields
                    .first()
                    .is_some_and(|field| field.name == CHUNK_SOURCE_ID_FIELD)
            })
            .map(|index| index.name.clone())
            .ok_or_else(|| {
                QueryError::execution(format!(
                    "chunk collection {} has no source index",
                    collection.name()
                ))
            })?;
        Ok(Self {
            collection,
            datastore,
            systemstore,
            index_manager,
            index_name,
        })
    }

    /// The live chunk documents of `parent`, by hash, in one scan that sees
    /// chunks staged in this transaction. Validated: what it finds decides writes.
    pub(crate) async fn stored_of(
        &self,
        parent: &str,
    ) -> Result<RapidHashMap<String, Vec<Stored>>> {
        let index = self.index()?;
        let mut entries = index
            .scan_prefix_validated(&self.datastore, &[NormalValue::String(parent.to_string())])
            .await
            .map_err(|error| {
                QueryError::execution(format!(
                    "chunk scan failed: {}",
                    crate::error::storage_detail(&error),
                ))
            })?;
        let mut stored: RapidHashMap<String, Vec<Stored>> = RapidHashMap::default();
        while let Some(entry) = entries
            .next()
            .await
            .map_err(|e| QueryError::execution(format!("chunk scan failed: {e}")))?
        {
            let mut values = entry.values.into_iter().skip(1);
            if let Some(hash) = values.next().and_then(text) {
                stored.entry(hash).or_default().push(Stored {
                    short_id: entry.doc_short_id,
                    source: values.next().and_then(text),
                });
            }
        }
        Ok(stored)
    }

    /// Whether a chunk naming `source` waits for that commit, so nothing here may delete it.
    pub(crate) async fn waits(
        &self,
        parent: &str,
        source: Option<&str>,
        merging: Option<&cid::Cid>,
    ) -> Result<bool> {
        let Some(source) = source else {
            return Ok(false);
        };
        Ok(
            !crate::chunk::source::is_merged(&self.systemstore, parent, source, merging)
                .await
                .map_err(|e| QueryError::execution(e.to_string()))?,
        )
    }

    /// Whether `doc_short_id` was stored under the collection's active embedding
    /// generation (always true when no embedding switch has occurred, and true
    /// across non-switch patches that keep the same `embedding_generation`).
    pub(crate) async fn is_current_generation(&self, doc_short_id: u64) -> Result<bool> {
        if self.collection.schema().embedding_generation.is_none() {
            return Ok(true);
        }
        let Some(stored_version) = self
            .collection
            .load_version(&self.datastore, doc_short_id)
            .await
            .map_err(|e| QueryError::execution(e.to_string()))?
        else {
            return Ok(false);
        };
        if stored_version == self.collection.version_id() {
            return Ok(true);
        }
        let relation = crate::chunk::replace_late::classify_chunk_version(
            &self.systemstore,
            self.collection.schema(),
            &stored_version,
        )
        .await
        .map_err(|e| QueryError::execution(e.to_string()))?;
        Ok(relation == crate::chunk::replace_late::ChunkVersionRelation::Active)
    }

    /// The chunks to delete, and the hashes still held, when the parent's field has one head.
    pub(crate) async fn settle(
        &self,
        parent: &str,
        used: &RapidHashSet<&str>,
        stored: &RapidHashMap<String, Vec<Stored>>,
        merging: Option<&cid::Cid>,
        winner: Option<&cid::Cid>,
    ) -> Result<Settled> {
        let winner = winner.map(cid::Cid::to_string);
        let switched = self.collection.schema().embedding_generation.is_some();
        let mut settled = Settled::default();
        for (hash, docs) in stored {
            let used = used.contains(hash.as_str());
            // A used hash keeps its lone chunk either way, unless the collection
            // switched generations and the lone chunk is from an older generation.
            if used && docs.len() == 1 && !switched {
                settled.held.insert(hash.clone());
                settled.kept.extend(docs.iter().map(|doc| doc.short_id));
                continue;
            }
            let mut ready = Vec::new();
            let mut waiting_current = false;
            for doc in docs {
                if switched && !self.is_current_generation(doc.short_id).await? {
                    // Superseded-generation chunks are never kept.
                    settled.delete.push(doc.short_id);
                    continue;
                }
                if !self.waits(parent, doc.source.as_deref(), merging).await? {
                    let other = winner.is_none() || doc.source != winner;
                    ready.push((other, self.doc_id(doc.short_id).await?, doc.short_id));
                } else {
                    waiting_current = true;
                    if used {
                        // A kept chunk is owed the vector it may lack.
                        settled.kept.push(doc.short_id);
                    }
                }
            }
            if used {
                // Keep the winning commit's chunk, else the smallest DocID. A later
                // merge may need the winner's, and a deleted ID can't come back.
                if !ready.is_empty() {
                    ready.sort_unstable();
                    settled.kept.push(ready.remove(0).2);
                    settled.held.insert(hash.clone());
                } else if waiting_current {
                    // A current-generation chunk that waits for its commit holds the hash too.
                    settled.held.insert(hash.clone());
                }
            }
            settled
                .delete
                .extend(ready.into_iter().map(|(_, _, short_id)| short_id));
        }
        Ok(settled)
    }

    /// The DocID of the chunk `doc_short_id`, empty when it has none.
    pub(crate) async fn doc_id(&self, doc_short_id: u64) -> Result<String> {
        Ok(
            crate::docid::map::get_doc_id(&self.systemstore, doc_short_id)
                .await
                .map_err(|e| QueryError::execution(e.to_string()))?
                .unwrap_or_default(),
        )
    }

    // Validated, since a parent's delete deletes what it finds.
    pub(super) async fn chunks_of(&self, parent: &str) -> Result<Vec<u64>> {
        let entries = self
            .index()?
            .scan_prefix_validated(&self.datastore, &[NormalValue::String(parent.to_string())])
            .await
            .map_err(|error| {
                QueryError::execution(format!(
                    "chunk scan failed: {}",
                    crate::error::storage_detail(&error),
                ))
            })?;
        short_ids(entries).await
    }

    /// The short IDs of `parent`'s chunks with `hash`; an encrypted one can have a copy per node.
    pub(crate) async fn chunks_with(&self, parent: &str, hash: &str) -> Result<Vec<u64>> {
        let entries = self.scan_of_hash(parent, hash).await?;
        short_ids(entries).await
    }

    fn index(&self) -> Result<&crate::index::manager::IndexType> {
        self.index_manager
            .get_index(&self.index_name)
            .ok_or_else(|| QueryError::execution("chunk source index is not loaded"))
    }

    async fn scan_of_hash(&self, parent: &str, hash: &str) -> Result<RangeIterator> {
        self.scan(&[
            NormalValue::String(parent.to_string()),
            NormalValue::String(hash.to_string()),
        ])
        .await
    }

    async fn scan(&self, prefix: &[NormalValue]) -> Result<RangeIterator> {
        self.index()?
            .scan_prefix(&self.datastore, prefix, false)
            .await
            .map_err(|e| QueryError::execution(format!("chunk scan failed: {e}")))
    }
}

// An index key does not record that a value was a string.
fn text(value: NormalValue) -> Option<String> {
    match value {
        NormalValue::Bytes(bytes) => String::from_utf8(bytes).ok(),
        NormalValue::String(text) => Some(text),
        _ => None,
    }
}

async fn short_ids(mut entries: RangeIterator) -> Result<Vec<u64>> {
    let entries = entries
        .collect_all()
        .await
        .map_err(|e| QueryError::execution(format!("chunk scan failed: {e}")))?;
    Ok(entries
        .into_iter()
        .map(|entry| entry.doc_short_id)
        .collect())
}
