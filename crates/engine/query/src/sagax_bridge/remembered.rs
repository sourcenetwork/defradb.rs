//! A query a node remembers by the exact text of its request.

use std::mem::size_of;
use std::sync::Arc;

use schema::{CollectionVersion, FieldDescription, IndexDescription};

use super::lower::LoweredQuery;
use crate::limits::QueryLimits;

/// A request's text lowered once, with what it was lowered against.
pub(crate) struct RememberedQuery {
    pub(crate) collection: Arc<CollectionVersion>,
    pub(crate) query_limits: QueryLimits,
    pub(crate) reads_indexes: bool,
    pub(crate) filters_checked: bool,
    pub(crate) output_key: String,
    pub(crate) lowered: LoweredQuery,
}

/// What a request is, to the extent a remembered query depends on it.
pub(crate) struct RequestView<'a> {
    pub(crate) collection: &'a Arc<CollectionVersion>,
    pub(crate) query_limits: QueryLimits,
    pub(crate) reads_indexes: bool,
    pub(crate) checks_filters: bool,
}

impl RememberedQuery {
    /// Whether this is the query `view`'s request would build for itself.
    pub(crate) fn serves(&self, view: &RequestView<'_>) -> bool {
        (Arc::ptr_eq(&self.collection, view.collection) || *self.collection == **view.collection)
            && self.query_limits == view.query_limits
            && self.reads_indexes == view.reads_indexes
            && (self.filters_checked || !view.checks_filters)
    }

    /// The bytes this entry holds for a request of `text_len` bytes, `None`
    /// when its collection cannot be measured.
    pub(crate) fn charged_bytes(&self, text_len: usize) -> Option<usize> {
        let collection = &self.collection;
        let collection_bytes = size_of::<CollectionVersion>()
            + collection.fields.len() * size_of::<FieldDescription>()
            + collection.indexes.len() * size_of::<IndexDescription>()
            + serde_json::to_vec(&**collection).ok()?.len();
        Some(
            size_of::<Self>()
                + 2 * text_len
                + self.output_key.len()
                + self.lowered.heap_bytes()
                + collection_bytes,
        )
    }
}
