//! Deferred maintenance of a vector index (`maintenance: DEFERRED`, Go's
//! sourcenetwork/defradb#5326).
//!
//! A write to a deferred index leaves the graph alone: it puts one pending
//! entry for its node, a blind write that conflicts with no other writer, and
//! asks for a drain once it commits. The drain applies a batch of entries to
//! the graph and deletes them in one transaction, reading each entry it
//! deletes, so an entry rewritten meanwhile makes the drain run again with the
//! newer one. A search scores the pending entries next to the graph's hits, so
//! a committed write is found right away (`proofs/tla/DeferredVector.tla`).

mod backlog;
mod drain;
pub mod entry;
mod search;

pub use backlog::{Backlog, Backlogs, PENDING_LIMIT};
pub use drain::KIND;
pub(crate) use drain::{kind, target};
pub use entry::{PendingEntry, PendingOp, PENDING};
pub(crate) use search::merge_pending;

use std::ops::ControlFlow;

use crate::index::error::Result;
use crate::index::vector::store::{NodeId, VectorNodeStore};

/// Records `entry` as its node's pending write, replacing any earlier one.
/// Blind: it reads nothing, so it conflicts with no other write.
pub async fn put_pending(store: &mut dyn VectorNodeStore, entry: &PendingEntry) -> Result<()> {
    store
        .put_aux(PENDING, &entry::node_key(entry.id), &entry.encode())
        .await
}

/// Drops the node's pending write, if any, without reading it.
pub async fn delete_pending(store: &mut dyn VectorNodeStore, id: NodeId) -> Result<()> {
    store.delete_aux(PENDING, &entry::node_key(id)).await
}

/// The node's pending write, read so a later rewrite of it fails this
/// transaction's commit.
pub async fn get_pending(store: &dyn VectorNodeStore, id: NodeId) -> Result<Option<PendingEntry>> {
    store
        .get_aux(PENDING, &entry::node_key(id))
        .await?
        .map(|bytes| entry::decode_value(id, &bytes))
        .transpose()
}

/// Whether the node has a pending write, read by a scan that validates
/// nothing. The write that follows a `true` puts the same key inside the
/// scanned range, so a drain that applied and deleted the entry after this
/// transaction's snapshot fails its commit (a write after a scan loses to a
/// newer delete): a replacement never brings back an entry the drain took.
pub async fn holds_pending(store: &dyn VectorNodeStore, id: NodeId) -> Result<bool> {
    let key = entry::node_key(id);
    let mut found = false;
    store
        .iterate_aux_while(PENDING, &key, &mut |stored, _| {
            found = stored == key.as_slice();
            Ok(ControlFlow::Break(()))
        })
        .await?;
    Ok(found)
}

/// Up to `limit` pending writes in node order, read by a scan that validates
/// nothing.
pub async fn list_pending(store: &dyn VectorNodeStore, limit: usize) -> Result<Vec<PendingEntry>> {
    let mut entries = Vec::new();
    if limit == 0 {
        return Ok(entries);
    }
    store
        .iterate_aux_while(PENDING, b"", &mut |key, value| {
            let id = entry::node_from_key(key)?;
            entries.push(entry::decode_value(id, value)?);
            if entries.len() >= limit {
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        })
        .await?;
    Ok(entries)
}

/// How many pending writes the index holds.
pub async fn count_pending(store: &dyn VectorNodeStore) -> Result<u64> {
    count_pending_up_to(store, u64::MAX).await
}

/// How many entries one slice of a count visits before it yields.
pub const COUNT_PAGE: u64 = 256;

/// How many pending writes the index holds, counting no further than `cap`,
/// by a scan that validates nothing. The transaction's own uncommitted
/// entries count; another transaction's do not.
///
/// The scan runs in pages of [`COUNT_PAGE`] entries and yields between them,
/// so counting a long backlog does not hold its worker. Each page starts
/// after the last key the previous one saw and holds no cursor across the
/// yield.
pub async fn count_pending_up_to(store: &dyn VectorNodeStore, cap: u64) -> Result<u64> {
    let mut count = 0;
    let mut start = Vec::new();
    while count < cap {
        let mut page = 0;
        let mut last: Option<Vec<u8>> = None;
        store
            .iterate_aux_from(PENDING, &start, &mut |key, _| {
                count += 1;
                page += 1;
                if count >= cap || page >= COUNT_PAGE {
                    last = Some(key.to_vec());
                    return Ok(ControlFlow::Break(()));
                }
                Ok(ControlFlow::Continue(()))
            })
            .await?;
        let Some(mut next) = last.filter(|_| count < cap) else {
            break;
        };
        // The smallest key after the last one counted.
        next.push(0);
        start = next;
        workers::yield_now().await;
    }
    Ok(count)
}
