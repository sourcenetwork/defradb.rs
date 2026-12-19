//! The deferred maintenance half of [`VectorIndex`]: its pending writes, and
//! applying them (`crate::index::vector::pending`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use schema::PendingLimit;
use storage::corekv::{MaybeSend, Reader, Writer};

use super::VectorIndex;
use crate::index::error::{Error, Result};
use crate::index::vector::engine::ann::VectorIndexEngine;
use crate::index::vector::pending::{self, Backlog, Backlogs, PendingEntry, PendingOp};
use crate::index::vector::store::NodeId;

/// Where one write to a vector index goes.
pub(super) enum Landing {
    /// A pending entry the drain applies later.
    Defer,
    /// The graph, in the writing transaction, superseding any pending entry.
    Inline,
    /// Nowhere: the pending set is at the index's `pendingLimit`.
    Refuse(Error),
}

impl VectorIndex {
    /// Lets a deferred index defer its writes, counting them in `backlogs`.
    /// Any other index is unchanged.
    pub fn defer_through(&mut self, backlogs: &Backlogs) {
        if self.is_deferred() {
            self.backlog = Some(backlogs.get(self.collection_short_id, self.desc.id));
        }
    }

    /// Marks this index as taking a peer's writes, which a positive
    /// `pendingLimit` never refuses: the limit bounds what this node's own
    /// writers add, and a merge always lands with its pending entry, so
    /// replication never stalls on a local admission rule.
    pub fn take_replicated_writes(&mut self) {
        self.replicated = true;
    }

    /// Whether the index is declared `maintenance: DEFERRED`.
    pub fn is_deferred(&self) -> bool {
        self.vector.maintenance.is_deferred()
    }

    /// This node's count of the index's pending writes, when it defers them.
    pub fn backlog(&self) -> Option<&Arc<Backlog>> {
        self.backlog.as_ref()
    }

    /// The pending writes made in this attempt; the counter stays shared, so
    /// a commit callback reads the final number.
    pub fn owed(&self) -> &Arc<AtomicU64> {
        &self.owed
    }

    /// Where the write of node `id` goes. A deferred index with a drain behind
    /// it defers, as its `pendingLimit` allows; any other index writes its
    /// graph.
    ///
    /// Without a `deferred` object the index keeps Go's rule: it defers until
    /// this node counts [`pending::PENDING_LIMIT`] writes, then writes inline.
    /// A positive `pendingLimit` is a soft limit on this node's own writers,
    /// read from the stored pending set itself, as this transaction sees it,
    /// by a scan that validates nothing and stops at the limit. Nothing is
    /// reserved, so a rolled-back statement, an aborted transaction or a
    /// crash leaves no count behind; writers running at once do not see each
    /// other's entries, so the set can exceed the limit by what they add. A
    /// write to a node that already has an entry replaces it; if a drain
    /// took that entry after this transaction's snapshot, the commit fails
    /// (`pending::holds_pending`), so no replacement brings one back. A
    /// replicated write is never refused, so the set also exceeds the limit
    /// by what peers send (`proofs/tla/DeferredVectorPendingLimit.tla`).
    pub(super) async fn landing<T>(&self, txn: &mut T, id: NodeId) -> Result<Landing>
    where
        T: Reader + Writer + MaybeSend,
    {
        let Some(backlog) = self.backlog.as_ref() else {
            return Ok(Landing::Inline);
        };
        let Some(config) = self.vector.deferred else {
            return Ok(if backlog.over_limit() {
                Landing::Inline
            } else {
                Landing::Defer
            });
        };
        Ok(match config.limit() {
            PendingLimit::Unbounded => Landing::Defer,
            PendingLimit::Inline => Landing::Inline,
            PendingLimit::Refuse(_) if self.replicated => Landing::Defer,
            PendingLimit::Refuse(limit) => {
                let store = self.store(txn).await?;
                if pending::count_pending_up_to(&store, limit).await? < limit
                    || pending::holds_pending(&store, id).await?
                {
                    Landing::Defer
                } else {
                    Landing::Refuse(Error::DeferredVectorPendingLimit {
                        index: self.desc.name.clone(),
                        limit,
                    })
                }
            }
        })
    }

    /// Records a pending write of `entry`'s node.
    pub(super) async fn defer<T>(&self, txn: &mut T, entry: PendingEntry) -> Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        pending::put_pending(&mut self.store(txn).await?, &entry).await?;
        self.owed.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// An inline write to a deferred index supersedes any pending write of
    /// the node, which the drain would otherwise apply over it later.
    pub(super) async fn supersede_pending<T>(&self, txn: &mut T, id: NodeId) -> Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        if !self.is_deferred() {
            return Ok(());
        }
        pending::delete_pending(&mut self.store(txn).await?, id).await
    }

    /// How many pending writes a deferred index holds, as `txn` sees them;
    /// `None` for any other index.
    pub async fn stored_pending<T>(&self, txn: &mut T) -> Result<Option<u64>>
    where
        T: Reader + Writer + MaybeSend,
    {
        if !self.is_deferred() {
            return Ok(None);
        }
        pending::count_pending(&self.store(txn).await?)
            .await
            .map(Some)
    }

    /// Every pending write of a deferred index, read on the caller's snapshot.
    pub(super) async fn pending_entries<T>(&self, txn: &mut T) -> Result<Vec<PendingEntry>>
    where
        T: Reader + Writer + MaybeSend,
    {
        let epoch = self.live_epoch(txn).await?;
        self.pending_entries_at(txn, epoch).await
    }

    pub(super) async fn pending_entries_at<T>(
        &self,
        txn: &mut T,
        epoch: u32,
    ) -> Result<Vec<PendingEntry>>
    where
        T: Reader + Writer + MaybeSend,
    {
        if !self.is_deferred() {
            return Ok(Vec::new());
        }
        pending::list_pending(&self.store_at(txn, epoch), usize::MAX).await
    }

    /// Applies the planned nodes' pending writes and deletes them, returning
    /// how many there were. Each entry is read so that a write replacing it
    /// before this transaction commits fails the commit: an entry is never
    /// deleted unapplied. A planned node with no entry left is skipped.
    pub async fn apply_planned<T>(&self, txn: &mut T, planned: &[NodeId]) -> Result<usize>
    where
        T: Reader + Writer + MaybeSend,
    {
        let mut entries = Vec::with_capacity(planned.len());
        {
            let store = self.store(txn).await?;
            for &id in planned {
                if let Some(entry) = pending::get_pending(&store, id).await? {
                    entries.push(entry);
                }
            }
        }
        self.apply_pending(txn, &entries).await?;
        let mut store = self.store(txn).await?;
        for entry in &entries {
            pending::delete_pending(&mut store, entry.id).await?;
        }
        Ok(entries.len())
    }

    /// Applies pending writes to the graph on `txn`, as their writes would
    /// have in sync mode, then lets the engine train or build if due.
    pub async fn apply_pending<T>(&self, txn: &mut T, entries: &[PendingEntry]) -> Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        let mut engine = self.engine(txn).await?;
        for entry in entries {
            match entry.op {
                PendingOp::Upsert => engine.insert(entry.id, &entry.vector).await?,
                PendingOp::Delete => {
                    engine.delete(entry.id).await?;
                }
            }
        }
        if engine.should_build_inline().await? {
            engine.build().await?;
        }
        Ok(())
    }

    /// Applies every pending write of a deferred index, read as a drain
    /// reads them. Nothing for any other index.
    pub(super) async fn apply_all_pending<T>(&self, txn: &mut T) -> Result<usize>
    where
        T: Reader + Writer + MaybeSend,
    {
        if !self.is_deferred() {
            return Ok(0);
        }
        let pending = pending::list_pending(&self.store(txn).await?, usize::MAX).await?;
        let ids: Vec<NodeId> = pending.iter().map(|entry| entry.id).collect();
        self.apply_planned(txn, &ids).await
    }
}
