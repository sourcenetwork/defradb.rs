//! How many pending writes a deferred vector index may hold.
//!
//! The spelling, `@index(vector: {maintenance: DEFERRED, deferred:
//! {pendingLimit: N}})`, is the one Go proposes in sourcenetwork/defradb#5328,
//! which is still open: Go v1.2.0 has no `Deferred` member and a Go node drops
//! it when it decodes a description. Without the object a deferred index keeps
//! Go's fixed behaviour: 1000 pending writes, then inline writes.

use serde::{Deserialize, Serialize};

/// The `deferred` object of a vector index declared `maintenance: DEFERRED`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferredVectorIndexConfig {
    /// Below zero: no limit. Zero: every write updates the graph inline.
    /// Above zero: a soft limit on documents with a pending entry, past which
    /// a write that would add one is refused.
    #[serde(rename = "PendingLimit")]
    pub pending_limit: i64,
}

/// What a write to a deferred index does about the pending set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingLimit {
    /// Every write defers.
    Unbounded,
    /// Every write updates the graph and leaves nothing pending.
    Inline,
    /// A write that would add a pending document is refused once the pending
    /// set it sees holds this many.
    Refuse(u64),
}

impl DeferredVectorIndexConfig {
    pub fn new(pending_limit: i64) -> Self {
        Self { pending_limit }
    }

    pub fn limit(self) -> PendingLimit {
        match u64::try_from(self.pending_limit) {
            Err(_) => PendingLimit::Unbounded,
            Ok(0) => PendingLimit::Inline,
            Ok(limit) => PendingLimit::Refuse(limit),
        }
    }
}
