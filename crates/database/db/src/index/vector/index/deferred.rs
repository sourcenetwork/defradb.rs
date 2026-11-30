//! Deferred maintenance for a vector index.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use storage::corekv::{MaybeSend, Reader, Writer};

use super::{VectorIndex, LIVE_EPOCH};
use crate::index::error::{Error, Result};
use crate::index::vector::engine::ann::VectorIndexEngine;
use crate::index::vector::pending::{self, Backlog, Backlogs, PendingEntry, PendingOp};
use crate::index::vector::store::{KvNodeStore, NodeId};

pub(super) enum PendingWrite {
    Defer,
    Inline { existing: bool },
    Reject { pending: u64, limit: u64 },
}

impl VectorIndex {
    pub fn defer_through(&mut self, backlogs: &Backlogs) {
        if self.is_deferred() {
            self.backlog = Some(backlogs.get(self.collection_short_id, self.desc.id));
        }
    }

    pub fn is_deferred(&self) -> bool {
        self.vector.maintenance.is_deferred()
    }

    pub fn backlog(&self) -> Option<&Arc<Backlog>> {
        self.backlog.as_ref()
    }

    pub fn owed(&self) -> &Arc<std::sync::atomic::AtomicU64> {
        &self.owed
    }

    pub fn superseded(&self) -> &Arc<std::sync::atomic::AtomicU64> {
        &self.superseded
    }

    pub(super) async fn pending_write<T>(&self, txn: &mut T, id: NodeId) -> Result<PendingWrite>
    where
        T: Reader + Writer + MaybeSend,
    {
        if !self.is_deferred() {
            return Ok(PendingWrite::Inline { existing: false });
        }
        let existing = pending::get_pending(&self.store(txn), id).await?.is_some();
        let Some(backlog) = self.backlog.as_ref() else {
            return Ok(PendingWrite::Inline { existing });
        };
        let Some(config) = self.vector.deferred else {
            let _ = self.count_backlog(txn, backlog).await?;
            self.reserve_new(backlog, existing);
            return Ok(PendingWrite::Defer);
        };
        if config.is_no_limit() {
            let _ = self.count_backlog(txn, backlog).await?;
            self.reserve_new(backlog, existing);
            return Ok(PendingWrite::Defer);
        }
        if config.updates_inline() {
            let _ = self.count_backlog(txn, backlog).await?;
            return Ok(PendingWrite::Inline { existing });
        }
        let limit = config.limit().ok_or_else(|| {
            Error::Other(format!(
                "vector index '{}' has an invalid deferred pending limit",
                self.desc.name
            ))
        })?;
        let pending = self.count_backlog(txn, backlog).await?;
        if existing {
            return Ok(PendingWrite::Defer);
        }
        if pending >= limit {
            return Ok(PendingWrite::Reject { pending, limit });
        }
        if !backlog.try_reserve(limit) {
            return Ok(PendingWrite::Reject {
                pending: backlog.pending(),
                limit,
            });
        }
        self.owed.fetch_add(1, Ordering::Relaxed);
        Ok(PendingWrite::Defer)
    }

    fn reserve_new(&self, backlog: &Arc<Backlog>, existing: bool) {
        if !existing {
            backlog.reserve(1);
            self.owed.fetch_add(1, Ordering::Relaxed);
        }
    }

    async fn count_backlog<T>(&self, txn: &mut T, backlog: &Arc<Backlog>) -> Result<u64>
    where
        T: Reader + Writer + MaybeSend,
    {
        match backlog.first_count() {
            pending::FirstCountClaim::Claimed(first_count) => {
                let stored = pending::count_pending(&self.store(txn)).await?;
                backlog.observe_stored(stored);
                first_count.complete();
                Ok(backlog.pending())
            }
            pending::FirstCountClaim::Initializing => {
                let stored = pending::count_pending(&self.store(txn)).await?;
                backlog.observe_stored(stored);
                Ok(backlog.pending())
            }
            pending::FirstCountClaim::Ready => Ok(backlog.pending()),
        }
    }

    pub(super) fn store<'txn, T>(&self, txn: &'txn mut T) -> KvNodeStore<'txn, T> {
        KvNodeStore::new(txn, self.collection_short_id, self.desc.id, LIVE_EPOCH)
    }

    pub(super) async fn defer<T>(&self, txn: &mut T, entry: PendingEntry) -> Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        pending::put_pending(&mut self.store(txn), &entry).await?;
        Ok(())
    }

    pub(super) async fn supersede_pending<T>(
        &self,
        txn: &mut T,
        id: NodeId,
        existing: bool,
    ) -> Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        if !existing {
            return Ok(());
        }
        pending::delete_pending(&mut self.store(txn), id).await?;
        self.superseded.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub(super) async fn pending_entries<T>(&self, txn: &mut T) -> Result<Vec<PendingEntry>>
    where
        T: Reader + Writer + MaybeSend,
    {
        if !self.is_deferred() {
            return Ok(Vec::new());
        }
        pending::list_pending(&self.store(txn), usize::MAX).await
    }

    pub async fn apply_planned<T>(&self, txn: &mut T, planned: &[NodeId]) -> Result<usize>
    where
        T: Reader + Writer + MaybeSend,
    {
        let mut entries = Vec::with_capacity(planned.len());
        {
            let store = self.store(txn);
            for &id in planned {
                if let Some(entry) = pending::get_pending(&store, id).await? {
                    entries.push(entry);
                }
            }
        }
        self.apply_pending(txn, &entries).await?;
        let mut store = self.store(txn);
        for entry in &entries {
            pending::delete_pending(&mut store, entry.id).await?;
        }
        Ok(entries.len())
    }

    pub async fn apply_pending<T>(&self, txn: &mut T, entries: &[PendingEntry]) -> Result<()>
    where
        T: Reader + Writer + MaybeSend,
    {
        let mut engine = self.engine(txn)?;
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

    pub(super) async fn apply_all_pending<T>(&self, txn: &mut T) -> Result<usize>
    where
        T: Reader + Writer + MaybeSend,
    {
        if !self.is_deferred() {
            return Ok(0);
        }
        let pending = pending::list_pending(&self.store(txn), usize::MAX).await?;
        let ids: Vec<NodeId> = pending.iter().map(|entry| entry.id).collect();
        self.apply_planned(txn, &ids).await
    }
}
