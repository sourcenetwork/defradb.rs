//! Reading through an index, with a deferred index's owed documents checked
//! live (`crate::index::deferred`).

use std::sync::Arc;

use datastore::NamespaceView;
use document::NormalValue;
use lens::TransformStore;
use schema::IndexDescription;
use storage::corekv::Reader;
use storage::index::{
    Bound, ExactMatchIterator, IndexIterator, IndexOverlay, OverlayReader, RangeIterator,
};
use storage::keys::{index_pending_log, index_position_key, IndexDataStoreKey};

use super::live::LiveDocs;
use super::live_keys::LiveKeys;
use super::{IndexManager, IndexType};
use crate::collection::Collection;
use crate::index::deferred::Frame;
use crate::index::error::Result;

/// Most owed documents any read through one deferred index overlays.
/// Above it the query falls back to the collection, bounding overlay cost.
pub(crate) const MAX_DEFERRED_OVERLAY_DOCS: usize = 1024;

/// An index as a read sees it.
pub struct IndexRead<'a> {
    index: &'a IndexType,
    overlay: Option<IndexOverlay>,
    live: Option<Box<LiveKeys>>,
}

impl IndexManager {
    /// The index `name` as a read on `datastore` sees it: a deferred index
    /// hides the stored entries of the documents it still owes and shows their
    /// live entries instead, including those this transaction owes. Owed
    /// documents are read through `lens_store`, as a backfill indexes them.
    pub async fn read_index(
        &self,
        datastore: &NamespaceView,
        systemstore: &NamespaceView,
        lens_store: Option<&Arc<dyn TransformStore>>,
        collection: &Collection,
        name: &str,
    ) -> Result<Option<IndexRead<'_>>> {
        self.read_index_for_scan(datastore, systemstore, lens_store, collection, name, None)
            .await
    }

    pub(crate) async fn read_index_for_scan(
        &self,
        datastore: &NamespaceView,
        systemstore: &NamespaceView,
        lens_store: Option<&Arc<dyn TransformStore>>,
        collection: &Collection,
        name: &str,
        seek: Option<&query::planner::index_selection::CursorSeek>,
    ) -> Result<Option<IndexRead<'_>>> {
        let Some(index) = self.indexes.get(name) else {
            return Ok(None);
        };
        let desc = index.description();
        if !self.is_deferred(desc, collection.schema()) {
            return Ok(Some(IndexRead {
                index,
                overlay: None,
                live: None,
            }));
        }
        let owed = self.owed(datastore, desc).await?;
        if owed.len() > MAX_DEFERRED_OVERLAY_DOCS {
            // An unindexed retry searches for a possibly filtered-out ID. Feed
            // the seek live collection keys instead, with no stale index entries.
            if seek.is_some() {
                return Ok(Some(IndexRead {
                    index,
                    overlay: None,
                    live: Some(Box::new(LiveKeys::new(
                        collection,
                        datastore,
                        systemstore,
                        lens_store,
                        desc,
                    ))),
                }));
            }
            return Err(crate::error::Error::DeferredIndexOverlayOutgrown {
                collection: collection.name().to_string(),
                count: owed.len(),
                limit: MAX_DEFERRED_OVERLAY_DOCS,
            });
        }
        if owed.is_empty() {
            return Ok(Some(IndexRead {
                index,
                overlay: None,
                live: None,
            }));
        }
        let (mut hidden, mut added) = (Vec::new(), Vec::new());
        let prefix = IndexDataStoreKey::index_prefix(self.collection_short_id, desc.id);
        let mut live_docs = LiveDocs::for_read(collection, datastore, systemstore, lens_store);
        for doc in owed {
            let record = index_position_key(self.collection_short_id, desc.id, doc);
            // It only says which stored keys to hide at this snapshot, so a
            // drain that moves it later is no conflict.
            let frame = Frame::new(&prefix, doc);
            let recorded =
                frame.recorded(datastore.get_parts(&record, &[]).await?.as_deref(), desc)?;
            if let Some(live) = live_docs.get(doc).await? {
                added.extend(self.live_entry_keys(
                    index,
                    doc,
                    &live,
                    collection.schema(),
                    &frame,
                    &recorded,
                )?);
            }
            hidden.extend(recorded);
        }
        Ok(Some(IndexRead {
            index,
            overlay: Some(IndexOverlay::new(prefix, hidden, added)),
            live: None,
        }))
    }

    /// The documents `index` owes an update: those in its log, and those this
    /// transaction appended, which have no position yet.
    async fn owed(&self, datastore: &NamespaceView, index: &IndexDescription) -> Result<Vec<u64>> {
        let log = index_pending_log(self.collection_short_id, index.id);
        Ok(
            crate::owed::waiting(datastore, &log, MAX_DEFERRED_OVERLAY_DOCS)
                .await?
                .into_iter()
                .collect(),
        )
    }
}

impl IndexRead<'_> {
    pub fn description(&self) -> &IndexDescription {
        self.index.description()
    }

    pub fn index(&self) -> &IndexType {
        self.index
    }

    pub async fn get(
        &self,
        txn: &dyn Reader,
        values: &[NormalValue],
    ) -> Result<ExactMatchIterator> {
        if self.live.is_some() {
            return Err(crate::Error::Other(
                "live index keys require a prefix or range scan".into(),
            ));
        }
        match &self.overlay {
            Some(overlay) => {
                self.index
                    .get(&OverlayReader::new(txn, overlay), values)
                    .await
            }
            None => self.index.get(txn, values).await,
        }
    }

    /// The entries whose first `values.len()` fields equal `values`, even when
    /// `values` does not name every indexed field. A value list longer than the
    /// index's fields is refused rather than silently truncated.
    ///
    /// An exact match finds the doc short ID right after the encoded values, so
    /// on a composite index a match on fewer of them names a key no entry has:
    /// the bytes it reads past are the next fields, not a short ID. Such a
    /// match is a prefix match — a lookup by a chunk's source ID covers the
    /// hash and source CID that follow it.
    pub async fn get_matching(
        &self,
        txn: &dyn Reader,
        values: &[NormalValue],
    ) -> Result<Box<dyn IndexIterator>> {
        let fields = self.description().fields.len();
        if values.len() > fields {
            return Err(crate::Error::Other(format!(
                "index '{}' match gives {} values for its {fields} fields",
                self.description().name,
                values.len()
            )));
        }
        if values.len() < fields {
            return Ok(Box::new(self.scan_prefix(txn, values, false).await?));
        }
        Ok(Box::new(self.get(txn, values).await?))
    }

    pub async fn scan(&self, txn: &dyn Reader, reverse: bool) -> Result<RangeIterator> {
        if self.live.is_some() {
            return Err(crate::Error::Other(
                "live index keys require a prefix or range scan".into(),
            ));
        }
        match &self.overlay {
            Some(overlay) => {
                self.index
                    .scan(&OverlayReader::new(txn, overlay), reverse)
                    .await
            }
            None => self.index.scan(txn, reverse).await,
        }
    }

    pub async fn scan_prefix(
        &self,
        txn: &dyn Reader,
        prefix_values: &[NormalValue],
        reverse: bool,
    ) -> Result<RangeIterator> {
        if let Some(live) = self.live.as_deref() {
            return self.index.scan_prefix(live, prefix_values, reverse).await;
        }
        match &self.overlay {
            Some(overlay) => {
                self.index
                    .scan_prefix(&OverlayReader::new(txn, overlay), prefix_values, reverse)
                    .await
            }
            None => self.index.scan_prefix(txn, prefix_values, reverse).await,
        }
    }

    pub async fn scan_range(
        &self,
        txn: &dyn Reader,
        prefix_values: &[NormalValue],
        lower: Bound,
        upper: Bound,
        reverse: bool,
    ) -> Result<RangeIterator> {
        if let Some(live) = self.live.as_deref() {
            return self
                .index
                .scan_range(live, prefix_values, lower, upper, reverse)
                .await;
        }
        match &self.overlay {
            Some(overlay) => {
                self.index
                    .scan_range(
                        &OverlayReader::new(txn, overlay),
                        prefix_values,
                        lower,
                        upper,
                        reverse,
                    )
                    .await
            }
            None => {
                self.index
                    .scan_range(txn, prefix_values, lower, upper, reverse)
                    .await
            }
        }
    }
}
