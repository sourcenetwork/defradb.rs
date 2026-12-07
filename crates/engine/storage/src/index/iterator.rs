//! Index iterator traits and types for scanning index entries
//!
//! This module provides the core abstractions for iterating over index entries:
//! - `IndexEntry`: A single index entry containing the doc short ID and field values
//! - `IndexIterator`: Trait for iterating over index entries
//! - Bound types for configuring range queries

use async_trait::async_trait;
use document::NormalValue;

use crate::corekv::{MaybeSend, Result};

/// A single entry from an index scan.
///
/// Contains the node-local doc short ID and the indexed field values for
/// that document. The public DocID is resolved from the short ID at the db
/// layer via the systemstore mapping. The values are in the same order as
/// the index field definitions.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexEntry {
    /// The doc short ID this entry points to
    pub doc_short_id: u64,
    /// The indexed field values in field order
    pub values: Vec<NormalValue>,
}

impl IndexEntry {
    /// Create a new index entry
    pub fn new(doc_short_id: u64, values: Vec<NormalValue>) -> Self {
        Self {
            doc_short_id,
            values,
        }
    }

    /// Create an index entry with a single value
    pub fn single(doc_short_id: u64, value: NormalValue) -> Self {
        Self {
            doc_short_id,
            values: vec![value],
        }
    }
}

/// Bound for range queries on an index field.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Bound {
    /// Include the bound value in the range (>=, <=)
    Inclusive(NormalValue),
    /// Exclude the bound value from the range (>, <)
    Exclusive(NormalValue),
    /// No bound (unbounded in this direction)
    Unbounded,
}

impl Bound {
    /// Create an inclusive bound (>=)
    pub fn ge(value: NormalValue) -> Self {
        Bound::Inclusive(value)
    }

    /// Create an exclusive bound (>)
    pub fn gt(value: NormalValue) -> Self {
        Bound::Exclusive(value)
    }

    /// Create an inclusive upper bound (<=)
    pub fn le(value: NormalValue) -> Self {
        Bound::Inclusive(value)
    }

    /// Create an exclusive upper bound (<)
    pub fn lt(value: NormalValue) -> Self {
        Bound::Exclusive(value)
    }

    /// Check if this bound is unbounded
    pub fn is_unbounded(&self) -> bool {
        matches!(self, Bound::Unbounded)
    }

    /// Get the value if this is a bounded value
    pub fn value(&self) -> Option<&NormalValue> {
        match self {
            Bound::Inclusive(v) | Bound::Exclusive(v) => Some(v),
            Bound::Unbounded => None,
        }
    }
}

/// Trait for iterating over index entries.
///
/// IndexIterator provides an async interface for scanning index entries.
/// Implementations handle the specific iteration strategy (exact match, prefix, range).
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait IndexIterator: MaybeSend {
    /// Advance to the next index entry.
    ///
    /// Returns:
    /// - `Ok(Some(IndexEntry))` if there is a next entry
    /// - `Ok(None)` if iteration is complete
    /// - `Err(Error)` if an error occurred
    async fn next(&mut self) -> Result<Option<IndexEntry>>;

    /// Close the iterator and release resources.
    async fn close(&mut self) -> Result<()>;

    /// Reset the iterator to the beginning.
    async fn reset(&mut self) -> Result<()>;

    /// Seek the iterator to the given raw storage key.
    ///
    /// Positions the iterator at the first entry at or after `key` (forward)
    /// or at or before `key` (reverse). Returns `true` if a valid position
    /// was found, `false` if no entries remain after seeking.
    ///
    /// Used by cursor pagination to skip directly into an index without
    /// scanning from the beginning. Default implementation returns `Ok(false)`.
    async fn seek(&mut self, _key: &[u8]) -> Result<bool> {
        Ok(false)
    }

    /// Collect all remaining entries into a Vec.
    ///
    /// Consumes the iterator. Use with caution for large result sets.
    async fn collect_all(&mut self) -> Result<Vec<IndexEntry>> {
        let mut results = Vec::new();
        while let Some(entry) = self.next().await? {
            results.push(entry);
        }
        Ok(results)
    }

    /// Collect all remaining entries, yielding whenever the budget is spent.
    async fn collect_all_with_budget(
        &mut self,
        budget: &mut workers::Budget,
    ) -> Result<Vec<IndexEntry>> {
        let mut results = Vec::new();
        loop {
            budget.spend(1).await;
            let Some(entry) = self.next().await? else {
                break;
            };
            results.push(entry);
        }
        Ok(results)
    }

    /// Count the remaining entries without collecting them.
    async fn count(&mut self) -> Result<usize> {
        let mut count = 0;
        while (self.next().await?).is_some() {
            count += 1;
        }
        Ok(count)
    }

    /// Count the remaining entries, stopping once `cap` is reached.
    ///
    /// Calls `next` at most `cap` times. Implementations must use storage
    /// bounds to avoid unbounded internal filtering during a single step.
    async fn count_up_to(&mut self, cap: usize) -> Result<usize> {
        let mut count = 0;
        while count < cap && (self.next().await?).is_some() {
            count += 1;
        }
        Ok(count)
    }
}

/// Implement `IndexIterator` for `Box<dyn IndexIterator>`
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl IndexIterator for Box<dyn IndexIterator> {
    async fn next(&mut self) -> Result<Option<IndexEntry>> {
        (**self).next().await
    }

    async fn close(&mut self) -> Result<()> {
        (**self).close().await
    }

    async fn reset(&mut self) -> Result<()> {
        (**self).reset().await
    }

    async fn seek(&mut self, key: &[u8]) -> Result<bool> {
        (**self).seek(key).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_index_entry_new() {
        let entry = IndexEntry::new(
            1,
            vec![
                NormalValue::String("alice".to_string()),
                NormalValue::Int(25),
            ],
        );
        assert_eq!(entry.doc_short_id, 1);
        assert_eq!(entry.values.len(), 2);
    }

    #[test]
    fn test_index_entry_single() {
        let entry = IndexEntry::single(1, NormalValue::String("alice".to_string()));
        assert_eq!(entry.doc_short_id, 1);
        assert_eq!(entry.values.len(), 1);
    }

    #[test]
    fn test_bound_inclusive() {
        let bound = Bound::ge(NormalValue::Int(10));
        assert!(!bound.is_unbounded());
        assert_eq!(bound.value(), Some(&NormalValue::Int(10)));
    }

    #[test]
    fn test_bound_exclusive() {
        let bound = Bound::gt(NormalValue::Int(10));
        assert!(!bound.is_unbounded());
        assert_eq!(bound.value(), Some(&NormalValue::Int(10)));
    }

    #[test]
    fn test_bound_unbounded() {
        let bound = Bound::Unbounded;
        assert!(bound.is_unbounded());
        assert_eq!(bound.value(), None);
    }

    struct Entries(std::vec::IntoIter<IndexEntry>);

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl IndexIterator for Entries {
        async fn next(&mut self) -> Result<Option<IndexEntry>> {
            Ok(self.0.next())
        }

        async fn close(&mut self) -> Result<()> {
            Ok(())
        }

        async fn reset(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn collect_all_with_budget_yields_after_a_full_slice() {
        workers::block_on(async {
            let mut iter = Entries(
                vec![
                    IndexEntry::single(1, NormalValue::Int(1)),
                    IndexEntry::single(2, NormalValue::Int(2)),
                    IndexEntry::single(3, NormalValue::Int(3)),
                ]
                .into_iter(),
            );
            let mut budget = workers::Budget::new(2);
            let mut collect = std::pin::pin!(iter.collect_all_with_budget(&mut budget));
            assert!(futures::poll!(collect.as_mut()).is_pending());
            assert_eq!(collect.await.unwrap().len(), 3);
        })
        .unwrap()
    }
}
