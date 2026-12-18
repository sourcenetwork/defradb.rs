//! Reading through an index, with a deferred index's owed documents checked
//! live (`crate::index::deferred`).

use std::sync::Arc;

use datastore::NamespaceView;
use document::NormalValue;
use lens::TransformStore;
use schema::IndexDescription;
use storage::corekv::{MaybeSend, Reader};
use storage::index::{
    Bound, ExactMatchIterator, IndexIterator, IndexOverlay, OverlayReader, RangeIterator,
};
use storage::keys::{index_pending_log, index_position_key, IndexDataStoreKey};

use super::live::LiveDocs;
use super::{IndexManager, IndexType};
use crate::collection::Collection;
use crate::index::deferred::Frame;
use crate::index::error::Result;

/// An index as a read sees it.
pub struct IndexRead<'a> {
    index: &'a IndexType,
    overlay: Option<IndexOverlay>,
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
        let Some(index) = self.indexes.get(name) else {
            return Ok(None);
        };
        let desc = index.description();
        if !self.is_deferred(desc, collection.schema()) {
            return Ok(Some(IndexRead {
                index,
                overlay: None,
            }));
        }
        let owed = self.owed(datastore, desc).await?;
        if owed.is_empty() {
            return Ok(Some(IndexRead {
                index,
                overlay: None,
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
        }))
    }

    /// The documents `index` owes an update: those in its log, and those this
    /// transaction appended, which have no position yet.
    async fn owed(&self, datastore: &NamespaceView, index: &IndexDescription) -> Result<Vec<u64>> {
        let log = index_pending_log(self.collection_short_id, index.id);
        Ok(crate::owed::waiting(datastore, &log)
            .await?
            .into_iter()
            .collect())
    }
}

impl IndexRead<'_> {
    pub fn description(&self) -> &IndexDescription {
        self.index.description()
    }

    pub fn index(&self) -> &IndexType {
        self.index
    }

    pub async fn get<R>(&self, txn: &R, values: &[NormalValue]) -> Result<ExactMatchIterator>
    where
        R: Reader + MaybeSend,
    {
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
    /// `values` does not name every indexed field.
    ///
    /// An exact match finds the doc short ID right after the encoded values, so
    /// on a composite index a match on fewer of them names a key no entry has:
    /// the bytes it reads past are the next fields, not a short ID. Such a
    /// match is a prefix match — a lookup by a chunk's source ID covers the
    /// hash and source CID that follow it.
    pub async fn get_matching<R>(
        &self,
        txn: &R,
        values: &[NormalValue],
    ) -> Result<Box<dyn IndexIterator>>
    where
        R: Reader + MaybeSend,
    {
        if values.len() < self.description().fields.len() {
            return Ok(Box::new(self.scan_prefix(txn, values, false).await?));
        }
        Ok(Box::new(self.get(txn, values).await?))
    }

    pub async fn scan<R>(&self, txn: &R, reverse: bool) -> Result<RangeIterator>
    where
        R: Reader + MaybeSend,
    {
        match &self.overlay {
            Some(overlay) => {
                self.index
                    .scan(&OverlayReader::new(txn, overlay), reverse)
                    .await
            }
            None => self.index.scan(txn, reverse).await,
        }
    }

    pub async fn scan_prefix<R>(
        &self,
        txn: &R,
        prefix_values: &[NormalValue],
        reverse: bool,
    ) -> Result<RangeIterator>
    where
        R: Reader + MaybeSend,
    {
        match &self.overlay {
            Some(overlay) => {
                self.index
                    .scan_prefix(&OverlayReader::new(txn, overlay), prefix_values, reverse)
                    .await
            }
            None => self.index.scan_prefix(txn, prefix_values, reverse).await,
        }
    }

    pub async fn scan_range<R>(
        &self,
        txn: &R,
        prefix_values: &[NormalValue],
        lower: Bound,
        upper: Bound,
        reverse: bool,
    ) -> Result<RangeIterator>
    where
        R: Reader + MaybeSend,
    {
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
