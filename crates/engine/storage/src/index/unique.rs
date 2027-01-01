//! UniqueIndex implementation for unique indexes

use async_trait::async_trait;
use document::NormalValue;
use schema::IndexDescription;

use super::eq_iterator::ExactMatchIterator;
use super::iterator::Bound;
use super::range_iterator::RangeIterator;
use super::validate_doc_short_id;
use super::CollectionIndex;
use crate::corekv::{IterOptions, Reader, ReaderWriter, Result};
use crate::keys::datastore::IndexedField;
use crate::keys::doc_id_index::{decode_doc_short_id, encode_doc_short_id};
use crate::keys::IndexDataStoreKey;

// A zero byte cannot start a nonzero short ID. Singletons keep the original
// ordered varint; a contested value starts with zero and holds two or more
// fixed-width short IDs in *public* ID order, never in numeric short-ID order.
const CONTESTED: u8 = 0;

/// Read a single winner without allocating. Maintenance can also inspect the
/// other claimants without exposing them to equality or range queries.
pub(super) fn decode_holders(value: &[u8]) -> Result<(u64, impl Iterator<Item = u64> + '_)> {
    let (winner, others) = if let Some(bytes) = value.strip_prefix(&[CONTESTED]) {
        let (ids, remainder) = bytes.as_chunks::<8>();
        if !remainder.is_empty() || ids.len() < 2 || ids.contains(&[0; 8]) {
            return Err(crate::corekv::Error::Other(
                "invalid unique index holders".into(),
            ));
        }
        (u64::from_be_bytes(ids[0]), &ids[1..])
    } else {
        (decode_doc_short_id(value)?, &[][..])
    };
    Ok((winner, others.iter().copied().map(u64::from_be_bytes)))
}

fn encode_holders(holders: &[u64]) -> Vec<u8> {
    if let [only] = holders {
        return encode_doc_short_id(*only);
    }
    let mut bytes = Vec::with_capacity(1 + 8 * holders.len());
    bytes.push(CONTESTED);
    for id in holders {
        bytes.extend_from_slice(&id.to_be_bytes());
    }
    bytes
}

/// A unique index implementation.
///
/// UniqueIndex stores the encoded doc short ID in the value, enforcing
/// that each indexed field value combination can only appear once.
///
/// Key format: `/[ColID]/[IdxID]/[EncodedFields]`
/// Value: one short ID, or a tagged sequence in public ID order for a
/// replicated collision. Only the first ID appears in query results.
///
/// For fields that allow NULL, entries fall back to the short-ID-in-key
/// layout (like SimpleIndex) so multiple documents with NULL can coexist.
pub struct UniqueIndex {
    /// The collection's short ID
    collection_short_id: u32,
    /// Index description from schema
    desc: IndexDescription,
}

impl UniqueIndex {
    /// Create a new UniqueIndex.
    ///
    /// # Panics
    ///
    /// Panics if the index description has `unique = false`. Use `SimpleIndex`
    /// for non-unique indexes.
    pub fn new(collection_short_id: u32, desc: IndexDescription) -> Self {
        assert!(
            desc.unique,
            "UniqueIndex requires unique index, got unique=false for index '{}'",
            desc.name
        );
        Self {
            collection_short_id,
            desc,
        }
    }

    /// Create a new UniqueIndex, returning an error if the description is invalid.
    pub fn try_new(collection_short_id: u32, desc: IndexDescription) -> Result<Self> {
        if !desc.unique {
            return Err(crate::corekv::Error::Other(format!(
                "UniqueIndex requires unique index, got unique=false for index '{}'",
                desc.name
            )));
        }
        Ok(Self {
            collection_short_id,
            desc,
        })
    }

    /// Get the index ID
    pub fn id(&self) -> u32 {
        self.desc.id
    }

    /// Validate that the number of values matches the index field count.
    fn validate_field_count(&self, values: &[NormalValue], doc_short_id: u64) -> Result<()> {
        if values.len() != self.desc.fields.len() {
            return Err(crate::corekv::Error::Other(format!(
                "index '{}' field count mismatch for document '{}': expected {} fields, got {}",
                self.desc.name,
                doc_short_id,
                self.desc.fields.len(),
                values.len()
            )));
        }
        Ok(())
    }

    /// Whether any value is outside the unique check: a nil, as Go's
    /// `hasIndexKeyNilField()`, or the JSON empty-array marker. Such an entry
    /// keeps the doc short ID in its key, so many documents may share it.
    fn has_never_unique_field(values: &[NormalValue]) -> bool {
        values.iter().any(NormalValue::is_never_unique)
    }

    /// Build the index key for given field values.
    ///
    /// For unique indexes, the doc short ID is NOT part of the key (it's in
    /// the value).
    fn build_key(&self, values: &[NormalValue]) -> Result<Vec<u8>> {
        let fields = self.build_indexed_fields(values);
        IndexDataStoreKey::new(self.collection_short_id, self.desc.id, fields).try_bytes()
    }

    /// Build the key with the doc short ID appended (for the NULL case).
    fn build_key_with_doc_short_id(
        &self,
        values: &[NormalValue],
        doc_short_id: u64,
    ) -> Result<Vec<u8>> {
        let fields = self.build_indexed_fields(values);
        IndexDataStoreKey::with_doc_short_id(
            self.collection_short_id,
            self.desc.id,
            fields,
            doc_short_id,
        )
        .try_bytes()
    }

    /// Build IndexedField structs from values and index description.
    fn build_indexed_fields(&self, values: &[NormalValue]) -> Vec<IndexedField> {
        values
            .iter()
            .zip(self.desc.fields.iter())
            .map(|(value, field_desc)| IndexedField::new(value.clone(), field_desc.descending))
            .collect()
    }

    /// Save a document to the index without checking uniqueness.
    ///
    /// Used to reclaim a stale entry or to install the deterministic winner of
    /// a merge conflict (#1111/#700): the caller has already decided this doc
    /// short ID owns the value, so uniqueness is enforced above rather than here.
    pub async fn save_blind(
        &self,
        txn: &mut dyn ReaderWriter,
        doc_short_id: u64,
        values: &[NormalValue],
    ) -> Result<()> {
        validate_doc_short_id(doc_short_id, &self.desc.name)?;
        self.validate_field_count(values, doc_short_id)?;

        if Self::has_never_unique_field(values) {
            let key = self.build_key_with_doc_short_id(values, doc_short_id)?;
            return txn.set(&key, &[]).await;
        }

        let key = self.build_key(values)?;
        txn.set(&key, &encode_doc_short_id(doc_short_id)).await
    }

    /// Return all claims, winner first, for merge and stale-entry repair.
    /// Never-unique entries have no shared slot.
    pub async fn holders(&self, txn: &dyn Reader, values: &[NormalValue]) -> Result<Vec<u64>> {
        if Self::has_never_unique_field(values) {
            return Ok(Vec::new());
        }
        let Some(existing) = txn.get(&self.build_key(values)?).await? else {
            return Ok(Vec::new());
        };
        // An empty slot still blocks a save, but has no claim to reconcile.
        if existing.is_empty() {
            return Ok(Vec::new());
        }
        let (winner, others) = decode_holders(&existing)?;
        Ok(std::iter::once(winner).chain(others).collect())
    }

    /// Persist a nonempty set of distinct claims in ascending public ID order.
    /// Only the database layer knows the public IDs behind the local numbers.
    pub async fn save_holders(
        &self,
        txn: &mut dyn ReaderWriter,
        values: &[NormalValue],
        holders: &[u64],
    ) -> Result<()> {
        let Some(&first) = holders.first() else {
            return Err(crate::corekv::Error::Other(
                "missing unique index holder".into(),
            ));
        };
        if Self::has_never_unique_field(values) {
            return Err(crate::corekv::Error::Other(
                "no shared slot for a non-unique value".into(),
            ));
        }
        self.validate_field_count(values, first)?;
        for &holder in holders {
            validate_doc_short_id(holder, &self.desc.name)?;
        }
        txn.set(&self.build_key(values)?, &encode_holders(holders))
            .await
    }

    /// The doc short ID currently holding the unique entry for `values`, if any.
    ///
    /// Unique enforcement's error path needs to know *who* holds the entry so
    /// the layer above can ask whether that document is still alive: an entry
    /// pointing at a deleted or missing document is stale damage (a store
    /// wounded before merge/delete index maintenance existed) and is safe to
    /// reclaim, because deletion is terminal — there is no resurrection path
    /// that could ever make the old holder live again (#1111/#700).
    ///
    /// Nil-bearing values embed the short ID in the key and are never unique, so
    /// they report no holder.
    pub async fn conflicting_doc_id(
        &self,
        txn: &dyn Reader,
        values: &[NormalValue],
    ) -> Result<Option<u64>> {
        if Self::has_never_unique_field(values) {
            return Ok(None);
        }
        Self::holder_for_key(txn, &self.build_key(values)?).await
    }

    async fn holder_for_key(txn: &dyn Reader, key: &[u8]) -> Result<Option<u64>> {
        match txn.get(key).await? {
            Some(existing) if !existing.is_empty() => Ok(Some(decode_holders(&existing)?.0)),
            _ => Ok(None),
        }
    }

    /// The doc short ID holding `values`, read as a validated index range.
    ///
    /// A unique conflict decision is a set decision: a concurrent write inside
    /// the exact key range aborts it at commit, even when this read finds the
    /// range empty. Unlike [`Self::conflicting_doc_id`], this opens an index
    /// iterator rather than a point read.
    pub async fn conflicting_entry_validated(
        &self,
        txn: &dyn Reader,
        values: &[NormalValue],
    ) -> Result<Option<u64>> {
        if Self::has_never_unique_field(values) {
            return Ok(None);
        }
        let fields = self.build_indexed_fields(values);
        let key =
            IndexDataStoreKey::new(self.collection_short_id, self.desc.id, fields).try_bytes()?;
        let options = IterOptions::default().with_prefix(key.clone());
        let mut entries = txn.iterator(options).await?;
        let holder = match entries.next().await? {
            Some(entry) if !entry.value.is_empty() => Some(decode_holders(&entry.value)?.0),
            _ => None,
        };
        entries.close().await?;
        Ok(holder)
    }

    /// Get the entry with exact field values.
    ///
    /// Returns an iterator that yields at most one document (uniqueness constraint).
    /// For NULL values, multiple documents may be returned (NULL is not unique).
    pub async fn get(
        &self,
        txn: &dyn Reader,
        values: &[NormalValue],
    ) -> Result<ExactMatchIterator> {
        ExactMatchIterator::new_unique(txn, self.collection_short_id, &self.desc, values).await
    }

    /// Scan all entries in the index.
    ///
    /// Returns an iterator over all index entries in order (or reverse order).
    pub async fn scan(&self, txn: &dyn Reader, reverse: bool) -> Result<RangeIterator> {
        RangeIterator::new_scan(txn, self.collection_short_id, &self.desc, true, reverse).await
    }

    /// Scan entries with a prefix match on the first N fields.
    ///
    /// Returns entries where the first `prefix_values.len()` fields match exactly.
    /// Useful for composite indexes.
    pub async fn scan_prefix(
        &self,
        txn: &dyn Reader,
        prefix_values: &[NormalValue],
        reverse: bool,
    ) -> Result<RangeIterator> {
        RangeIterator::new_prefix(
            txn,
            self.collection_short_id,
            &self.desc,
            true,
            prefix_values,
            reverse,
        )
        .await
    }

    /// Scan entries within a range on a field.
    ///
    /// Optionally match first `prefix_values.len()` fields exactly,
    /// then apply bounds on the next field.
    pub async fn scan_range(
        &self,
        txn: &dyn Reader,
        prefix_values: &[NormalValue],
        lower: Bound,
        upper: Bound,
        reverse: bool,
    ) -> Result<RangeIterator> {
        RangeIterator::new_range(
            txn,
            self.collection_short_id,
            &self.desc,
            true,
            prefix_values,
            lower,
            upper,
            reverse,
        )
        .await
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl CollectionIndex for UniqueIndex {
    fn description(&self) -> &IndexDescription {
        &self.desc
    }

    fn key_prefix(&self) -> Vec<u8> {
        IndexDataStoreKey::index_prefix(self.collection_short_id, self.desc.id)
    }

    async fn save(
        &self,
        txn: &mut dyn ReaderWriter,
        doc_short_id: u64,
        values: &[NormalValue],
    ) -> Result<()> {
        validate_doc_short_id(doc_short_id, &self.desc.name)?;
        self.validate_field_count(values, doc_short_id)?;

        // Special case: if any value is nil, allow multiple entries
        // by appending the doc short ID to the key (like SimpleIndex)
        if Self::has_never_unique_field(values) {
            let key = self.build_key_with_doc_short_id(values, doc_short_id)?;
            return txn.set(&key, &[]).await;
        }

        let key = self.build_key(values)?;

        // Check for existing entry (uniqueness constraint).
        // Any existing key is a violation during save (create). Unlike update(),
        // save() should never encounter the same key for the same document — that
        // would indicate duplicate values within the same document (e.g., JSON
        // array self-duplicates like [5, 8, 5]).
        if txn.has(&key).await? {
            return Err(crate::corekv::Error::UniqueConstraintViolation);
        }

        // Store the encoded doc short ID as the value
        txn.set(&key, &encode_doc_short_id(doc_short_id)).await
    }

    async fn update(
        &self,
        txn: &mut dyn ReaderWriter,
        doc_short_id: u64,
        old_values: &[NormalValue],
        new_values: &[NormalValue],
    ) -> Result<()> {
        validate_doc_short_id(doc_short_id, &self.desc.name)?;
        self.validate_field_count(old_values, doc_short_id)?;
        self.validate_field_count(new_values, doc_short_id)?;

        if Self::has_never_unique_field(new_values) {
            let key = self.build_key_with_doc_short_id(new_values, doc_short_id)?;
            self.delete(txn, doc_short_id, old_values).await?;
            return txn.set(&key, &[]).await;
        }

        let new_key = self.build_key(new_values)?;
        if let Some(holder) = Self::holder_for_key(txn, &new_key).await? {
            if holder != doc_short_id {
                return Err(crate::corekv::Error::UniqueConstraintViolation);
            }
            // A scan can return bytes for a string. Replaying the winner must
            // leave the whole physical slot intact, including any other claims.
            if !Self::has_never_unique_field(old_values) && self.build_key(old_values)? == new_key {
                return Ok(());
            }
            return self.delete(txn, doc_short_id, old_values).await;
        }
        self.delete(txn, doc_short_id, old_values).await?;
        txn.set(&new_key, &encode_doc_short_id(doc_short_id)).await
    }

    async fn delete(
        &self,
        txn: &mut dyn ReaderWriter,
        doc_short_id: u64,
        values: &[NormalValue],
    ) -> Result<()> {
        validate_doc_short_id(doc_short_id, &self.desc.name)?;
        self.validate_field_count(values, doc_short_id)?;

        if Self::has_never_unique_field(values) {
            let key = self.build_key_with_doc_short_id(values, doc_short_id)?;
            txn.delete(&key).await
        } else {
            let key = self.build_key(values)?;
            let Some(existing) = txn.get(&key).await? else {
                return Ok(());
            };
            if existing.is_empty() {
                return txn.delete(&key).await;
            }
            let (winner, others) = decode_holders(&existing)?;
            if existing[0] != CONTESTED {
                if winner == doc_short_id {
                    txn.delete(&key).await?;
                }
                return Ok(());
            }
            // Remove this document only. The remaining claims are already in
            // public ID order, so the first survivor is the next winner.
            let mut remaining = std::iter::once(winner).chain(others).collect::<Vec<_>>();
            let Some(at) = remaining.iter().position(|&id| id == doc_short_id) else {
                return Ok(());
            };
            remaining.remove(at);
            txn.set(&key, &encode_holders(&remaining)).await
        }
    }

    async fn remove_all(&self, txn: &mut dyn ReaderWriter) -> Result<()> {
        let prefix = IndexDataStoreKey::index_prefix(self.collection_short_id, self.desc.id);
        // Iterate over all keys with this prefix and delete them
        let opts = IterOptions::default().with_prefix(prefix.clone());
        let mut iter = txn.iterator(opts).await?;

        // Collect keys first using the async collect_all method
        let items = iter.collect_all().await?;
        let keys_to_delete: Vec<Vec<u8>> = items.into_iter().map(|kv| kv.key).collect();

        for key in keys_to_delete {
            txn.delete(&key).await?;
        }
        Ok(())
    }
}
