//! The writes of a deferred index (`crate::index::deferred`).

use std::sync::atomic::Ordering;
use std::sync::Arc;

use datastore::NamespaceView;
use document::NormalValue;
use schema::{CollectionVersion, IndexDescription};
use storage::keys::{index_pending_log, index_position_key};

use super::{IndexManager, IndexType};
use crate::index::deferred::{encode_record, target, Frame};
use crate::index::error::{Error, Result};

impl IndexManager {
    pub(crate) fn is_deferred(&self, index: &IndexDescription, schema: &CollectionVersion) -> bool {
        crdt::deferred_index(index, schema, &self.crdts)
    }

    /// Owes `index` an update of the document (`crate::owed::owe`).
    pub(crate) async fn owe(
        &self,
        datastore: &NamespaceView,
        index: &IndexDescription,
        doc_short_id: u64,
    ) -> Result<()> {
        crate::owed::owe(
            datastore,
            &index_pending_log(self.collection_short_id, index.id),
            target(self.collection_short_id, index.id),
            doc_short_id,
            self.asks.as_ref(),
        )
        .await
        .map_err(Error::from)
    }

    /// Asks, once the write commits, for a drain of each deferred vector
    /// index it gave pending writes, and counts them in the index's backlog.
    /// One callback per index however many documents the write touches; it
    /// reads the attempt's final count when it runs.
    pub(crate) async fn ask_vector_drains(&self, datastore: &NamespaceView) -> Result<()> {
        let Some(asks) = self.asks.as_ref() else {
            return Ok(());
        };
        for index in self.indexes.values() {
            let IndexType::Vector(vector) = index else {
                continue;
            };
            let Some(backlog) = vector.backlog() else {
                continue;
            };
            if vector.owed().load(Ordering::Relaxed) == 0 {
                continue;
            }
            let target = crate::index::vector::pending::target(
                self.collection_short_id,
                index.description().id,
            );
            let (backlog, owed) = (Arc::clone(backlog), Arc::clone(vector.owed()));
            crate::owed::ask(datastore, target, asks, move || {
                backlog.add(owed.load(Ordering::Relaxed));
            })
            .await?;
        }
        Ok(())
    }

    /// The keys of the entries `index` holds for a document with these values.
    pub(crate) fn entry_keys(
        index: &IndexType,
        doc_short_id: u64,
        value_sets: &[Vec<NormalValue>],
    ) -> Result<Vec<Vec<u8>>> {
        let IndexType::Simple(simple) = index else {
            return Err(Error::Other(format!(
                "index '{}' is deferred but not a simple index",
                index.description().name
            )));
        };
        value_sets
            .iter()
            .map(|values| simple.entry_key(values, doc_short_id))
            .collect::<storage::corekv::Result<_>>()
            .map_err(Error::Storage)
    }

    /// Both the read overlay and the drain move a deferred document from
    /// its recorded keys. Only a legacy field needs those keys decoded.
    pub(crate) fn live_entry_keys(
        &self,
        index: &IndexType,
        doc_short_id: u64,
        doc: &document::Document,
        schema: &CollectionVersion,
        frame: &Frame<'_>,
        recorded: &[Vec<u8>],
    ) -> Result<Vec<Vec<u8>>> {
        let desc = index.description();
        let values = match self.extract_index_values(doc, desc, schema) {
            Err(Error::Document(document::Error::StoredJsonTooDeep)) if !recorded.is_empty() => {
                let mut old = Vec::with_capacity(recorded.len());
                for mut bytes in recorded.iter().filter_map(|key| frame.values(key)) {
                    let mut row = Vec::with_capacity(desc.fields.len());
                    for field in &desc.fields {
                        let (rest, value) = storage::field_value::decode_field_value(
                            bytes,
                            field.descending,
                            &schema::FieldKind::blob(),
                        )?;
                        row.push(value);
                        bytes = rest;
                    }
                    old.push(row);
                }
                Self::carry_index_values(doc, desc, schema, &old)?
            }
            result => result?,
        };
        Self::entry_keys(index, doc_short_id, &values)
    }

    /// Writes a document's entries and its position record. Only a writer
    /// that knows nothing else holds them may: a create, or a backfill that
    /// found no record.
    pub(crate) async fn place(
        &self,
        datastore: &NamespaceView,
        index: &IndexType,
        doc_short_id: u64,
        value_sets: &[Vec<NormalValue>],
    ) -> Result<()> {
        let prefix = storage::keys::IndexDataStoreKey::index_prefix(
            self.collection_short_id,
            index.description().id,
        );
        self.place_with_prefix(datastore, index, doc_short_id, value_sets, &prefix)
            .await
    }

    async fn place_with_prefix(
        &self,
        datastore: &NamespaceView,
        index: &IndexType,
        doc_short_id: u64,
        value_sets: &[Vec<NormalValue>],
        prefix: &[u8],
    ) -> Result<()> {
        let keys = Self::entry_keys(index, doc_short_id, value_sets)?;
        for key in &keys {
            datastore.set(key, &[]).await?;
        }
        let id = index.description().id;
        datastore
            .set(
                &index_position_key(self.collection_short_id, id, doc_short_id),
                &encode_record(&Frame::new(prefix, doc_short_id), &keys)?,
            )
            .await
            .map_err(Error::from)
    }

    /// A rebuild's write of one document after the clear. A drain may have
    /// moved the entry since, so the keys the record names go first. The
    /// record is read unvalidated: the put below conflicts with a drain that
    /// moved it anywhere else.
    pub(crate) async fn replace(
        &self,
        datastore: &NamespaceView,
        index: &IndexType,
        doc_short_id: u64,
        value_sets: &[Vec<NormalValue>],
    ) -> Result<()> {
        let record = index_position_key(
            self.collection_short_id,
            index.description().id,
            doc_short_id,
        );
        let prefix = storage::keys::IndexDataStoreKey::index_prefix(
            self.collection_short_id,
            index.description().id,
        );
        let old = Frame::new(&prefix, doc_short_id).recorded(
            datastore.get_parts(&record, &[]).await?.as_deref(),
            index.description(),
        )?;
        let new = Self::entry_keys(index, doc_short_id, value_sets)?;
        for key in old.iter().filter(|key| !new.contains(key)) {
            datastore.delete(key).await?;
        }
        self.place_with_prefix(datastore, index, doc_short_id, value_sets, &prefix)
            .await
    }

    /// A backfill of one document: placed unless a drain or a create got
    /// there first. The record read decides, so a drain racing this write
    /// makes one of them run again.
    pub(crate) async fn backfill(
        &self,
        datastore: &NamespaceView,
        index: &IndexType,
        doc_short_id: u64,
        value_sets: &[Vec<NormalValue>],
    ) -> Result<()> {
        let record = index_position_key(
            self.collection_short_id,
            index.description().id,
            doc_short_id,
        );
        if datastore.get(&record).await?.is_some() {
            return Ok(());
        }
        self.place(datastore, index, doc_short_id, value_sets).await
    }
}
