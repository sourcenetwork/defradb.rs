//! A replicator's stored record narrowed in the transaction that reads it.

use storage::corekv;
use storage::stores::peerstore::{ReplicatorRemoveRewrite, ReplicatorRemoveRewriteOutcome};

#[cfg(test)]
#[path = "../tests/unit/replicator_persist.rs"]
mod tests;

/// `stored` without `removed`, their filters and chunk pairs. It only drops:
/// a collection an add put there since the removal began stays.
pub(crate) fn narrowed(mut stored: p2p::ReplicatorInfo, removed: &[String]) -> p2p::ReplicatorInfo {
    for collection_id in removed {
        stored.remove_collection(collection_id);
    }
    stored
}

/// The rewrite [`storage::stores::Peerstore::remove_replicator_collections`]
/// runs on the row it reads: the record [`narrowed`] by `removed`, deleted
/// once its last collection is gone, left alone when nothing changes (a new
/// incarnation would fail an install still replaying for nothing).
pub(crate) fn removal_rewrite(removed: Vec<String>) -> ReplicatorRemoveRewrite {
    Box::new(move |bytes| {
        // An unreadable record's filters are unknown; rewriting it would drop them.
        let stored = p2p::ReplicatorInfo::from_bytes(bytes)
            .map_err(|error| corekv::Error::Serialization(error.to_string()))?;
        let info = narrowed(stored.clone(), &removed);
        if info == stored {
            return Ok(ReplicatorRemoveRewriteOutcome::Unchanged);
        }
        if info.collections.is_empty() {
            return Ok(ReplicatorRemoveRewriteOutcome::Delete);
        }
        info.to_bytes()
            .map(ReplicatorRemoveRewriteOutcome::Replace)
            .map_err(|error| corekv::Error::Serialization(error.to_string()))
    })
}
