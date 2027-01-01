//! What orders the rows of a view that another view reads
//! (`defra.view.order.view_rows`, `proofs/lean/ViewRowOrder.lean`): the
//! group each row belongs to, then its place in that group's output. Never
//! the order the view happens to return them in.

use defra_core::doc_id::ParsedDocId;
use defra_core::view_block::GroupKey;
use serde_json::Value as JsonValue;
use sha2::{Digest, Sha256};

use crate::error::{QueryError, Result};
use crate::planner::Doc;

/// The bytes a group sorts by.
type GroupBytes = [u8; 32];

/// The group of a view that is one group, and of rows read from storage,
/// which come back in row key order: their place alone orders them.
const WHOLE: GroupBytes = [0; 32];

/// A row's group and its place in it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RowKey {
    group: GroupBytes,
    index: u64,
}

impl RowKey {
    /// The key of the row a stored view returns at `position`.
    pub(crate) fn stored(position: u64) -> Self {
        Self {
            group: WHOLE,
            index: position,
        }
    }
}

/// What puts a live view's outputs into groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RowsBy {
    /// Nothing: the view is All scope.
    Whole,
    /// The source document each came from, by its grouping ID, the order a
    /// stored Single view is served in.
    SourceDocument,
    /// The root document each came from, by docID, the order a stored view
    /// that is neither Single nor All is built in.
    RootDocument,
    /// The values at these indexes of the source row, a `groupBy`'s.
    Values(Vec<usize>),
}

/// Gives a live view's outputs their row keys, as they are written. Each
/// input's outputs are written together, before the next input's.
pub(crate) struct RowKeys {
    by: RowsBy,
    last: Option<GroupBytes>,
    next: u64,
}

impl RowKeys {
    pub(crate) fn new(by: RowsBy) -> Self {
        Self {
            by,
            last: None,
            next: 0,
        }
    }

    /// Numbers outputs from the start again.
    pub(crate) fn restart(&mut self) {
        self.last = None;
        self.next = 0;
    }

    /// The group of the outputs of `input`. A row of another view keeps the
    /// group it has there.
    pub(crate) fn group_of(&self, input: &Doc) -> Result<GroupBytes> {
        match &self.by {
            RowsBy::Whole => Ok(WHOLE),
            RowsBy::Values(indexes) => {
                let values: Vec<Option<&JsonValue>> =
                    indexes.iter().map(|index| input.get(*index)).collect();
                let bytes = serde_json::to_vec(&values).map_err(|error| {
                    QueryError::internal(format!("a view's group values did not encode: {error}"))
                })?;
                Ok(Sha256::digest(bytes).into())
            }
            RowsBy::SourceDocument | RowsBy::RootDocument => {
                if let Some(key) = input.row_key() {
                    return Ok(key.group);
                }
                let doc_id = input.doc_id().ok_or_else(|| {
                    QueryError::internal("a view's source row has no document to order it by")
                })?;
                let doc = *ParsedDocId::from_string(doc_id)
                    .map_err(|error| QueryError::internal(error.to_string()))?
                    .uuid()
                    .as_bytes();
                if self.by == RowsBy::SourceDocument {
                    return Ok(GroupKey::Source(doc).grouping_id().0);
                }
                let mut group = WHOLE;
                group[..doc.len()].copy_from_slice(&doc);
                Ok(group)
            }
        }
    }

    /// The key of the next output, one of `group`'s; of the whole view's
    /// when no input was read yet.
    pub(crate) fn next_key(&mut self, group: Option<GroupBytes>) -> RowKey {
        let group = group.unwrap_or(WHOLE);
        if self.last != Some(group) {
            self.last = Some(group);
            self.next = 0;
        }
        let index = self.next;
        self.next += 1;
        RowKey { group, index }
    }
}

#[cfg(test)]
#[path = "row_key_tests.rs"]
mod tests;
