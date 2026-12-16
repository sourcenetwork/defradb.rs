use document::NormalValue;
use schema::IndexDescription;

use storage::corekv::{MaybeSend, Reader, Writer};
use storage::index::{
    Bound, CollectionIndex, ExactMatchIterator, FullTextIndex, RangeIterator, SimpleIndex,
    UniqueIndex,
};

use crate::index::vector::index::VectorIndex;

/// Which concrete index a collection entry is, and the dispatch over them.
///
/// An enum rather than `dyn CollectionIndex`, because that trait's methods are
/// generic over the transaction type and so not object-safe. It lives beside
/// the manager that dispatches on it rather than in `storage` with the
/// implementations, so a kind whose engine lives here can be a variant.
#[non_exhaustive]
#[expect(
    clippy::large_enum_variant,
    reason = "Keep all indexes inline to avoid an allocation."
)]
pub enum IndexType {
    Simple(SimpleIndex),
    Unique(UniqueIndex),
    FullText(FullTextIndex),
    Vector(VectorIndex),
}

impl IndexType {
    /// Create the appropriate index type based on description.
    ///
    /// A vector description reaches [`IndexType::try_new`] instead, because a
    /// vector index can be rejected (out-of-range parameters) and this cannot
    /// report that. A vector description here falls back to an ordered index
    /// rather than silently mis-indexing.
    pub fn new(collection_short_id: u32, desc: IndexDescription) -> Self {
        if desc.is_vector() {
            if let Ok(index) = VectorIndex::try_new(collection_short_id, desc.clone()) {
                return IndexType::Vector(index);
            }
        }
        if desc.resolved_unique() {
            IndexType::Unique(UniqueIndex::new(collection_short_id, desc))
        } else {
            IndexType::Simple(SimpleIndex::new(collection_short_id, desc))
        }
    }

    /// Like [`IndexType::new`], but surfaces why a vector description was
    /// refused rather than quietly building something else.
    pub fn try_new(
        collection_short_id: u32,
        desc: IndexDescription,
    ) -> crate::index::error::Result<Self> {
        if let Some(fulltext) = desc.fulltext().cloned() {
            return Ok(IndexType::FullText(FullTextIndex::new(
                collection_short_id,
                desc,
                fulltext,
            )));
        }
        if desc.is_vector() {
            return Ok(IndexType::Vector(VectorIndex::try_new(
                collection_short_id,
                desc,
            )?));
        }
        Ok(Self::new(collection_short_id, desc))
    }

    /// Get a mutable reference to the VectorIndex if this is one.
    pub fn as_vector_mut(&mut self) -> Option<&mut VectorIndex> {
        match self {
            IndexType::Vector(idx) => Some(idx),
            _ => None,
        }
    }

    /// Get a reference to the VectorIndex if this is one.
    pub fn as_vector(&self) -> Option<&VectorIndex> {
        match self {
            IndexType::Vector(idx) => Some(idx),
            _ => None,
        }
    }

    /// Get the index description.
    pub fn description(&self) -> &IndexDescription {
        match self {
            IndexType::Simple(idx) => idx.description(),
            IndexType::Unique(idx) => idx.description(),
            IndexType::FullText(idx) => idx.description(),
            IndexType::Vector(idx) => idx.description(),
        }
    }

    /// Get a reference to the FullTextIndex if this is one.
    pub fn as_fulltext(&self) -> Option<&FullTextIndex> {
        match self {
            IndexType::FullText(idx) => Some(idx),
            _ => None,
        }
    }

    /// Save adds a new document to the index.
    pub async fn save<T>(
        &self,
        txn: &mut T,
        doc_short_id: u64,
        values: &[NormalValue],
    ) -> crate::Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        Ok(self.save_storage(txn, doc_short_id, values).await?)
    }

    /// Update modifies an existing document's index entry.
    pub async fn update<T>(
        &self,
        txn: &mut T,
        doc_short_id: u64,
        old_values: &[NormalValue],
        new_values: &[NormalValue],
    ) -> crate::Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        match self {
            IndexType::Simple(idx) => Ok(idx
                .update(txn, doc_short_id, old_values, new_values)
                .await?),
            IndexType::Unique(idx) => Ok(idx
                .update(txn, doc_short_id, old_values, new_values)
                .await?),
            IndexType::FullText(idx) => Ok(idx
                .update(txn, doc_short_id, old_values, new_values)
                .await?),
            IndexType::Vector(idx) => Ok(idx
                .update(txn, doc_short_id, old_values, new_values)
                .await?),
        }
    }

    /// Delete removes a document from the index.
    pub async fn delete<T>(
        &self,
        txn: &mut T,
        doc_short_id: u64,
        values: &[NormalValue],
    ) -> crate::Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        match self {
            IndexType::Simple(idx) => Ok(idx.delete(txn, doc_short_id, values).await?),
            IndexType::Unique(idx) => Ok(idx.delete(txn, doc_short_id, values).await?),
            IndexType::FullText(idx) => Ok(idx.delete(txn, doc_short_id, values).await?),
            IndexType::Vector(idx) => Ok(idx.delete(txn, doc_short_id, values).await?),
        }
    }

    /// Gives a vector index one chance to train and build, if it should. A
    /// no-op for every other index kind, which has nothing to train.
    pub async fn build_if_needed<T>(&self, txn: &mut T) -> crate::Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        match self {
            IndexType::Simple(_) | IndexType::Unique(_) | IndexType::FullText(_) => Ok(()),
            IndexType::Vector(idx) => idx.build_if_needed(txn).await,
        }
    }

    /// Removes up to `limit` of this index's keys after `after`
    /// ([`CollectionIndex::remove_page`]).
    pub async fn remove_page<T>(
        &self,
        txn: &mut T,
        after: Option<&[u8]>,
        limit: usize,
    ) -> crate::Result<(usize, Option<Vec<u8>>)>
    where
        T: Reader + Writer + MaybeSend,
    {
        match self {
            IndexType::Simple(idx) => Ok(idx.remove_page(txn, after, limit).await?),
            IndexType::Unique(idx) => Ok(idx.remove_page(txn, after, limit).await?),
            IndexType::FullText(idx) => Ok(idx.remove_page(txn, after, limit).await?),
            IndexType::Vector(idx) => Ok(idx.remove_page(txn, after, limit).await?),
        }
    }

    /// RemoveAll removes all entries for this index.
    pub async fn remove_all<T>(&self, txn: &mut T) -> crate::Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        match self {
            IndexType::Simple(idx) => Ok(idx.remove_all(txn).await?),
            IndexType::Unique(idx) => Ok(idx.remove_all(txn).await?),
            IndexType::FullText(idx) => Ok(idx.remove_all(txn).await?),
            IndexType::Vector(idx) => Ok(idx.remove_all(txn).await?),
        }
    }

    /// Get all entries with exact field values.
    pub async fn get<R>(&self, txn: &R, values: &[NormalValue]) -> crate::Result<ExactMatchIterator>
    where
        R: Reader + MaybeSend,
    {
        Ok(self.get_storage(txn, values).await?)
    }

    /// Scan all entries in the index.
    pub async fn scan<R>(&self, txn: &R, reverse: bool) -> crate::Result<RangeIterator>
    where
        R: Reader + MaybeSend,
    {
        match self {
            IndexType::Simple(idx) => Ok(idx.scan(txn, reverse).await?),
            IndexType::Unique(idx) => Ok(idx.scan(txn, reverse).await?),
            IndexType::FullText(_) | IndexType::Vector(_) => Err(storage::corekv::Error::Other(
                "scan is not supported on full-text or vector indexes: neither \
                 stores entries in key order"
                    .to_string(),
            )
            .into()),
        }
    }

    /// Scan entries with a prefix match on the first N fields.
    pub async fn scan_prefix<R>(
        &self,
        txn: &R,
        prefix_values: &[NormalValue],
        reverse: bool,
    ) -> crate::Result<RangeIterator>
    where
        R: Reader + MaybeSend,
    {
        Ok(self
            .scan_prefix_storage(txn, prefix_values, reverse)
            .await?)
    }

    /// Scan entries within a range on a field.
    pub async fn scan_range<R>(
        &self,
        txn: &R,
        prefix_values: &[NormalValue],
        lower: Bound,
        upper: Bound,
        reverse: bool,
    ) -> crate::Result<RangeIterator>
    where
        R: Reader + MaybeSend,
    {
        Ok(self
            .scan_range_storage(txn, prefix_values, lower, upper, reverse)
            .await?)
    }

    pub(crate) async fn save_storage<T>(
        &self,
        txn: &mut T,
        doc_short_id: u64,
        values: &[NormalValue],
    ) -> storage::corekv::Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        match self {
            IndexType::Simple(idx) => idx.save(txn, doc_short_id, values).await,
            IndexType::Unique(idx) => idx.save(txn, doc_short_id, values).await,
            IndexType::FullText(idx) => idx.save(txn, doc_short_id, values).await,
            IndexType::Vector(idx) => idx.save(txn, doc_short_id, values).await,
        }
    }

    pub(crate) async fn get_storage<R>(
        &self,
        txn: &R,
        values: &[NormalValue],
    ) -> storage::corekv::Result<ExactMatchIterator>
    where
        R: Reader + MaybeSend,
    {
        match self {
            IndexType::Simple(idx) => idx.get(txn, values).await,
            IndexType::Unique(idx) => idx.get(txn, values).await,
            IndexType::FullText(_) | IndexType::Vector(_) => Err(storage::corekv::Error::Other(
                "exact match get is not supported on full-text or vector indexes: neither \
                 stores entries in key order"
                    .to_string(),
            )),
        }
    }

    pub(crate) async fn scan_prefix_storage<R>(
        &self,
        txn: &R,
        prefix_values: &[NormalValue],
        reverse: bool,
    ) -> storage::corekv::Result<RangeIterator>
    where
        R: Reader + MaybeSend,
    {
        match self {
            IndexType::Simple(idx) => idx.scan_prefix(txn, prefix_values, reverse).await,
            IndexType::Unique(idx) => idx.scan_prefix(txn, prefix_values, reverse).await,
            IndexType::FullText(_) | IndexType::Vector(_) => Err(storage::corekv::Error::Other(
                "scan_prefix is not supported on full-text or vector indexes: neither \
                 stores entries in key order"
                    .to_string(),
            )),
        }
    }

    /// A prefix scan validated at commit, for a decision on what it finds.
    pub async fn scan_prefix_validated<R>(
        &self,
        txn: &R,
        prefix_values: &[NormalValue],
    ) -> crate::Result<RangeIterator>
    where
        R: Reader + MaybeSend,
    {
        match self {
            IndexType::Simple(idx) => Ok(idx.scan_prefix_validated(txn, prefix_values).await?),
            _ => Err(storage::corekv::Error::Other(
                "a validated prefix scan needs an ordered, non-unique index".to_string(),
            )
            .into()),
        }
    }

    /// Scan entries within a range on a field.
    pub(crate) async fn scan_range_storage<R>(
        &self,
        txn: &R,
        prefix_values: &[NormalValue],
        lower: Bound,
        upper: Bound,
        reverse: bool,
    ) -> storage::corekv::Result<RangeIterator>
    where
        R: Reader + MaybeSend,
    {
        match self {
            IndexType::Simple(idx) => {
                idx.scan_range(txn, prefix_values, lower, upper, reverse)
                    .await
            }
            IndexType::Unique(idx) => {
                idx.scan_range(txn, prefix_values, lower, upper, reverse)
                    .await
            }
            IndexType::FullText(_) | IndexType::Vector(_) => Err(storage::corekv::Error::Other(
                "scan_range is not supported on full-text or vector indexes: neither \
                 stores entries in key order"
                    .to_string(),
            )),
        }
    }
}
