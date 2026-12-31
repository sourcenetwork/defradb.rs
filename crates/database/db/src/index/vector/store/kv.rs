//! [`VectorNodeStore`] over a transaction.
//!
//! Borrows the transaction rather than owning it, so every write lands in the
//! caller's transaction. Traversal is advisory, additions are operands, and
//! structural replacements retain validated reads.

use std::fmt;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use storage::corekv::{AppendLog, IterOptions, Key, ReaderWriter};
use storage::keys::datastore::{
    vector_epoch_prefix, vector_pending_log, VectorAuxKey, VectorIndexKey,
};

use super::{
    IterateAuxCallback, IterateAuxWhileCallback, IterateNodesCallback, IteratePendingLogCallback,
    Meta, Node, NodeId, VectorNodeStore, WriteAuxFromNodesCallback,
};
use crate::index::error::Result;
use crate::index::vector::codec::{decode_meta, decode_node, encode_meta, encode_node};
use crate::index::vector::documents::VectorField;
use crate::index::vector::engine::ann::Admit;

/// One epoch of one vector index, over a transaction.
pub struct KvNodeStore<'txn> {
    txn: &'txn mut dyn ReaderWriter,
    collection_short_id: u32,
    index_id: u32,
    epoch: u32,
    reads: Option<&'txn AtomicU64>,
    /// Where a node's full vector is read from, for a kind that keeps its
    /// nodes without one. `None` for a store whose nodes hold their vectors.
    vector_field: Option<VectorField>,
}

impl fmt::Debug for KvNodeStore<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KvNodeStore")
            .field("collection_short_id", &self.collection_short_id)
            .field("index_id", &self.index_id)
            .field("epoch", &self.epoch)
            .field("reads", &self.reads)
            .finish_non_exhaustive()
    }
}

impl<'txn> KvNodeStore<'txn> {
    pub fn new(
        txn: &'txn mut dyn ReaderWriter,
        collection_short_id: u32,
        index_id: u32,
        epoch: u32,
    ) -> Self {
        Self {
            txn,
            collection_short_id,
            index_id,
            epoch,
            reads: None,
            vector_field: None,
        }
    }

    /// Reads a node's full vector from the document it indexes, on this
    /// transaction's snapshot, rather than from the node's own value.
    pub fn reading_documents(mut self, field: Option<VectorField>) -> Self {
        self.vector_field = field;
        self
    }

    /// The vector of the document node `id` indexes, on this transaction's
    /// snapshot, or empty when there is none to rank: no document, or one
    /// whose field no longer holds a vector.
    ///
    /// No deletion marker is consulted. A deleted document's node is
    /// tombstoned by the delete itself, in the same transaction, so the
    /// tombstone is what a search sees; and a deferred index's pending delete
    /// is dropped by `pending::merge_pending` before this is reached.
    async fn document_vector(&self, id: NodeId) -> Result<Vec<f32>> {
        let Some(field) = &self.vector_field else {
            return Ok(Vec::new());
        };
        self.read();
        // Unvalidated: the vector ranks a candidate, it decides no write, so
        // an update to the document while this transaction commits must not
        // fail it. A merge reads one per node it plans.
        let Some(bytes) = self.txn.get_parts(&field.key(id), &[]).await? else {
            return Ok(Vec::new());
        };
        Ok(field.decode(&bytes)?.unwrap_or_default())
    }

    /// Adds one to `reads` for every entry this store reads from the
    /// transaction: a point read, or an entry a scan yields. Writes and this
    /// transaction's own unflushed appends are not reads.
    pub fn counting_reads(mut self, reads: &'txn AtomicU64) -> Self {
        self.reads = Some(reads);
        self
    }

    fn read(&self) {
        if let Some(reads) = self.reads {
            reads.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Which build of the index this reads and writes.
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    fn aux_key(&self, kind: u8, key: &[u8]) -> Vec<u8> {
        VectorAuxKey::new(
            self.collection_short_id,
            self.index_id,
            self.epoch,
            kind,
            key,
        )
        .bytes()
    }

    fn node_key(&self, id: NodeId) -> Vec<u8> {
        VectorIndexKey::node(self.collection_short_id, self.index_id, self.epoch, id.0).bytes()
    }

    fn meta_key(&self) -> Vec<u8> {
        VectorIndexKey::meta(self.collection_short_id, self.index_id, self.epoch).bytes()
    }

    fn node_prefix(&self) -> Vec<u8> {
        VectorIndexKey::node_prefix(self.collection_short_id, self.index_id, self.epoch).bytes()
    }

    fn pending_log_keys(&self) -> AppendLog {
        vector_pending_log(self.collection_short_id, self.index_id, self.epoch)
    }

    /// Every key of this build: nodes, meta, and every aux kind beside them.
    fn epoch_prefix(&self) -> Vec<u8> {
        vector_epoch_prefix(self.collection_short_id, self.index_id, self.epoch)
    }
}

/// The iterator is reopened per batch because deleting through a live one is
/// not defined for every backend.
const CLEAR_BATCH: usize = 1024;

impl KvNodeStore<'_> {
    /// Removes this build's first `limit` keys (at least one) after `after`:
    /// its epoch keys in key order, then, once none is left, its pending log's
    /// entries in position order, both counted against the one `limit`.
    /// Returns how many it removed and the last of them, as
    /// `CollectionIndex::remove_page` does, so a caller clears a large build in
    /// bounded transactions by passing that key back; fewer than `limit` means
    /// none is left after `after`.
    ///
    /// These are every key family a build writes, listed here once. The scan
    /// covers the whole epoch prefix rather than the node prefix, which is what
    /// makes "every key" true: the aux space holds a partitioned kind's
    /// centroids, codebooks and inverted lists, and a graph kind's adjacency,
    /// and none of it is under the node prefix. Leaving it behind corrupts a
    /// reindex, because a surviving trained-state marker makes the engine
    /// append to lists built from centroids that are gone. The pending log
    /// sits outside the epoch prefix, because regolith classifies a log by its
    /// key's family, and only a truncation removes its entries; leaving them
    /// behind leaks one entry per deferred write on a drop. A prefix rather
    /// than a per-kind sweep covers a kind added later without anyone
    /// remembering to add it here.
    ///
    /// The pending log keeps its head, which regolith never rewinds; only its
    /// entries go.
    pub async fn remove_page(
        &mut self,
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<(usize, Option<Vec<u8>>)> {
        let limit = limit.max(1);
        let log = self.pending_log_keys();
        let in_log = after.is_some_and(|after| after.starts_with(log.entry_prefix()));
        let (mut removed, mut last) = (0, None);
        if !in_log {
            let keys = self.page(self.epoch_prefix(), after, limit).await?;
            for key in &keys {
                self.txn.delete(key).await?;
            }
            removed = keys.len();
            last = keys.last().cloned();
            if removed == limit {
                return Ok((removed, last));
            }
        }
        let entries = self
            .page(
                log.entry_prefix().to_vec(),
                after.filter(|_| in_log),
                limit - removed,
            )
            .await?;
        // Only the positions still there: each one in a range costs a delete.
        let mut runs: Vec<(u64, u64)> = Vec::new();
        for key in &entries {
            let at = entry_position(&log, key)?;
            match runs.last_mut() {
                Some((_, through)) if *through + 1 == at => *through = at,
                _ => runs.push((at, at)),
            }
        }
        for (first, through) in runs {
            self.txn.truncate_log(&log, first..=through).await?;
        }
        Ok((removed + entries.len(), entries.last().cloned().or(last)))
    }

    /// Up to `limit` keys under `prefix` after `after`.
    async fn page(
        &self,
        prefix: Vec<u8>,
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let mut options = IterOptions::default()
            .with_prefix(prefix)
            .with_keys_only(true);
        if let Some(after) = after {
            let mut start = after.to_vec();
            start.push(0);
            options = options.with_start(start);
        }
        let mut keys = Vec::new();
        let mut iter = self.txn.iterator(options).await?;
        while keys.len() < limit {
            let Some(pair) = iter.next().await? else {
                break;
            };
            self.read();
            keys.push(pair.key);
        }
        iter.close().await?;
        Ok(keys)
    }

    /// Counts the epoch's live nodes with a validated range scan. A reindex
    /// clear uses this after its last page: it removes node keys before the
    /// counter, and writers may restore a node behind the clear cursor, so
    /// the count written after the clear must include every surviving node
    /// and conflict if a writer changes one before this transaction commits.
    pub async fn count_live_nodes_validated(&self) -> Result<i64> {
        let mut live = 0i64;
        let mut iter = self
            .txn
            .iterator(
                IterOptions::default()
                    .with_prefix(self.node_prefix())
                    .with_validation(true),
            )
            .await?;
        while let Some(pair) = iter.next().await? {
            self.read();
            let node = decode_node(&pair.value)?;
            if !node.deleted {
                live = live.saturating_add(1);
            }
        }
        iter.close().await?;
        Ok(live)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl VectorNodeStore for KvNodeStore<'_> {
    async fn get_node_advisory(&self, id: NodeId) -> Result<Option<Node>> {
        self.read();
        self.txn
            .get_parts(&self.node_key(id), &[])
            .await?
            .map(|bytes| decode_node(&bytes))
            .transpose()
    }

    async fn get_node_for_links(&self, id: NodeId) -> Result<Option<Node>> {
        self.read();
        self.txn
            .get_parts(&self.node_key(id), &[0])
            .await?
            .map(|bytes| decode_node(&bytes))
            .transpose()
    }

    async fn add_link(&mut self, id: NodeId, layer: usize, neighbor: NodeId) -> Result<()> {
        let layer = u32::try_from(layer)
            .map_err(|_| crate::index::error::Error::Other("link layer overflow".into()))?;
        self.txn
            .merge(
                &self.node_key(id),
                &storage::merge::vector::links(layer, neighbor.0),
            )
            .await?;
        Ok(())
    }

    async fn put_node(&mut self, node: Node) -> Result<()> {
        let key = self.node_key(node.id);
        self.txn.set(&key, &encode_node(&node)).await?;
        Ok(())
    }

    /// Only a store told where the documents are, and that the collection
    /// allows it, leaves vectors out of its nodes; any other keeps them, as
    /// every index did before this layout.
    fn leaves_vectors_out(&self) -> bool {
        self.vector_field
            .as_ref()
            .is_some_and(VectorField::drops_vectors)
    }

    async fn get_node_stored(&self, id: NodeId) -> Result<Option<Node>> {
        self.read();
        match self.txn.get(&self.node_key(id)).await? {
            Some(bytes) => Ok(Some(decode_node(&bytes)?)),
            None => Ok(None),
        }
    }

    /// A node with its vector filled in from the document it indexes when its
    /// stored value holds none, which is the trained layout.
    async fn get_node(&self, id: NodeId) -> Result<Option<Node>> {
        let Some(mut node) = self.get_node_stored(id).await? else {
            return Ok(None);
        };
        // A tombstone is never ranked, so its document is never read.
        if node.deleted || self.vector_field.is_none() || !node.vector.is_empty() {
            return Ok(Some(node));
        }
        node.vector = self.document_vector(id).await?;
        if node.vector.is_empty() {
            // No document holds a vector for it any more: a tombstone.
            node.deleted = true;
        }
        Ok(Some(node))
    }

    async fn get_meta(&self) -> Result<Option<Meta>> {
        self.read();
        match self.txn.get(&self.meta_key()).await? {
            Some(bytes) => Ok(Some(decode_meta(&bytes)?)),
            None => Ok(None),
        }
    }

    async fn get_meta_advisory(&self) -> Result<Option<Meta>> {
        self.read();
        match self.txn.get_parts(&self.meta_key(), &[]).await? {
            Some(bytes) => Ok(Some(decode_meta(&bytes)?)),
            // Creating the first entry point is an ordinary one-winner decision.
            None => self.get_meta().await,
        }
    }

    async fn add_counts(&mut self, live: i64, waste: u64) -> Result<()> {
        self.txn
            .merge(
                &self.meta_key(),
                &storage::merge::vector::counts(live, waste),
            )
            .await?;
        Ok(())
    }

    async fn put_meta(&mut self, meta: Meta) -> Result<()> {
        let key = self.meta_key();
        self.txn.set(&key, &encode_meta(&meta)).await?;
        Ok(())
    }

    /// Streams the epoch's nodes, holding one at a time rather than the graph.
    /// The prefix stops at this epoch's node discriminator.
    async fn scan_nodes(&self, limit: usize, visit: &mut dyn IterateNodesCallback) -> Result<bool> {
        scan_records(self, limit, None, visit).await
    }

    async fn scan_nodes_admitted(
        &self,
        limit: usize,
        admit: &dyn Admit,
        visit: &mut dyn IterateNodesCallback,
    ) -> Result<bool> {
        scan_records(self, limit, Some(admit), visit).await
    }

    /// Removes every key of this build, in batches, so the memory held is
    /// bounded by the batch size rather than by the number of nodes: the same
    /// families, in the same order, as a paged drop through
    /// [`KvNodeStore::remove_page`].
    async fn clear(&mut self) -> Result<()> {
        let mut after = None;
        loop {
            let (removed, last) = self.remove_page(after.as_deref(), CLEAR_BATCH).await?;
            if removed < CLEAR_BATCH {
                return Ok(());
            }
            after = last;
            // A full batch means more work remains in this transaction; give
            // the worker a turn rather than monopolising it.
            workers::yield_now().await;
        }
    }

    async fn get_aux(&self, kind: u8, key: &[u8]) -> Result<Option<Bytes>> {
        self.read();
        Ok(self.txn.get(&self.aux_key(kind, key)).await?)
    }

    async fn get_aux_advisory(&self, kind: u8, key: &[u8]) -> Result<Option<Bytes>> {
        self.read();
        Ok(self.txn.get_parts(&self.aux_key(kind, key), &[]).await?)
    }

    async fn put_aux(&mut self, kind: u8, key: &[u8], value: &[u8]) -> Result<()> {
        let full = self.aux_key(kind, key);
        self.txn.set(&full, value).await?;
        Ok(())
    }

    async fn add_aux_counter(&mut self, kind: u8, key: &[u8], delta: i64) -> Result<()> {
        self.txn
            .merge(
                &self.aux_key(kind, key),
                &storage::merge::counter_i64(delta),
            )
            .await?;
        Ok(())
    }

    async fn delete_aux(&mut self, kind: u8, key: &[u8]) -> Result<()> {
        let full = self.aux_key(kind, key);
        self.txn.delete(&full).await?;
        Ok(())
    }

    async fn write_aux_from_nodes(
        &mut self,
        kind: u8,
        encode: &mut dyn WriteAuxFromNodesCallback,
    ) -> Result<u64> {
        let mut iter = self
            .txn
            .iterator(IterOptions::default().with_prefix(self.node_prefix()))
            .await?;
        let mut count = 0;
        while let Some(pair) = iter.next().await? {
            self.read();
            let node = decode_node(&pair.value)?;
            if node.deleted {
                continue;
            }
            let (key, value) = encode(node)?;
            self.txn.set(&self.aux_key(kind, &key), &value).await?;
            count += 1;
        }
        Ok(count)
    }

    /// Streams one kind's entries, holding one at a time. The prefix stops at
    /// this epoch's discriminator, so a scan cannot reach the graph or another
    /// kind.
    async fn iterate_aux(
        &self,
        kind: u8,
        key_prefix: &[u8],
        visit: &mut dyn IterateAuxCallback,
    ) -> Result<()> {
        self.iterate_aux_while(kind, key_prefix, &mut |key: &[u8], value: &[u8]| {
            visit(key, value).map(|()| ControlFlow::Continue(()))
        })
        .await
    }

    async fn iterate_aux_while(
        &self,
        kind: u8,
        key_prefix: &[u8],
        visit: &mut dyn IterateAuxWhileCallback,
    ) -> Result<()> {
        let prefix = self.aux_key(kind, key_prefix);
        // Every stored entry has a separator after the discriminator, whether
        // or not the scan narrowed by a prefix.
        let strip = self.aux_key(kind, &[]).len() + 1;
        let mut iter = self
            .txn
            .iterator(IterOptions::default().with_prefix(prefix))
            .await?;
        while let Some(pair) = iter.next().await? {
            self.read();
            let key = pair.key.get(strip..).unwrap_or_default();
            if visit(key, &pair.value)?.is_break() {
                break;
            }
        }
        Ok(())
    }

    async fn iterate_aux_from(
        &self,
        kind: u8,
        start: &[u8],
        visit: &mut dyn IterateAuxWhileCallback,
    ) -> Result<()> {
        let prefix = self.aux_key(kind, &[]);
        let strip = prefix.len() + 1;
        let mut options = IterOptions::default().with_prefix(prefix);
        if !start.is_empty() {
            options = options.with_start(self.aux_key(kind, start));
        }
        let mut iter = self.txn.iterator(options).await?;
        while let Some(pair) = iter.next().await? {
            self.read();
            let key = pair.key.get(strip..).unwrap_or_default();
            if visit(key, &pair.value)?.is_break() {
                break;
            }
        }
        Ok(())
    }

    /// The head is read like any log key, never validated.
    async fn pending_log_head(&self) -> Result<u64> {
        self.read();
        self.txn
            .get(self.pending_log_keys().head_key())
            .await?
            .map_or(Ok(0), |bytes| be_u64(&bytes))
    }

    async fn append_pending_log(&mut self, entry: &[u8]) -> Result<()> {
        let log = self.pending_log_keys();
        self.txn.append(&log, entry, None).await?;
        Ok(())
    }

    async fn own_pending_log(&self) -> Result<Vec<Vec<u8>>> {
        Ok(self.txn.appended(&self.pending_log_keys()).await?)
    }

    async fn pending_log_entry(&self, position: u64) -> Result<Option<Bytes>> {
        self.read();
        Ok(self
            .txn
            .get(&self.pending_log_keys().entry_key(position))
            .await?)
    }

    /// Entry keys sort by position (zero-padded decimal), so a prefix scan
    /// visits the oldest entry held first.
    async fn iterate_pending_log(&self, visit: &mut dyn IteratePendingLogCallback) -> Result<()> {
        let log = self.pending_log_keys();
        let mut iter = self
            .txn
            .iterator(IterOptions::default().with_prefix(log.entry_prefix().to_vec()))
            .await?;
        while let Some(pair) = iter.next().await? {
            self.read();
            let position = entry_position(&log, &pair.key)?;
            if visit(position, &pair.value)?.is_break() {
                break;
            }
        }
        Ok(())
    }

    async fn truncate_pending_log(&mut self, from: u64, through: u64) -> Result<()> {
        let log = self.pending_log_keys();
        self.txn.truncate_log(&log, from..=through).await?;
        Ok(())
    }

    async fn pending_log_tail(&self) -> Result<Option<u64>> {
        let mut tail = None;
        self.iterate_pending_log(&mut |position, _| {
            tail = Some(position);
            Ok(ControlFlow::Break(()))
        })
        .await?;
        Ok(tail)
    }
}

/// The position an entry key names.
fn entry_position(log: &AppendLog, key: &[u8]) -> Result<u64> {
    let digits = key.get(log.entry_prefix().len()..).unwrap_or_default();
    std::str::from_utf8(digits)
        .ok()
        .and_then(|digits| digits.parse().ok())
        .ok_or_else(|| {
            crate::index::error::Error::Other("pending log entry key is not a position".into())
        })
}

/// A count or a log head: eight big-endian bytes.
fn be_u64(bytes: &[u8]) -> Result<u64> {
    bytes.try_into().map(u64::from_be_bytes).map_err(|_| {
        crate::index::error::Error::Other("pending log number is not eight bytes".into())
    })
}

/// The record walk both scans share: it fills a node's vector from its
/// document only for a node `admit` takes, so a filter that rejects most of
/// the corpus costs one record read per node and no document read.
async fn scan_records(
    store: &KvNodeStore<'_>,
    mut limit: usize,
    admit: Option<&dyn Admit>,
    visit: &mut dyn IterateNodesCallback,
) -> Result<bool> {
    let mut iter = store
        .txn
        .iterator(IterOptions::default().with_prefix(store.node_prefix()))
        .await?;
    while let Some(pair) = iter.next().await? {
        store.read();
        if limit == 0 {
            return Ok(false);
        }
        limit -= 1;
        let mut node = decode_node(&pair.value)?;
        if node.deleted {
            continue;
        }
        if admit.is_some_and(|admit| !admit.admits(node.id)) {
            continue;
        }
        // The trained layout keeps no vector in the node: it is read from
        // the document, one per node, as a point read would read it. Only a
        // node the filter admits is read: a rejected one is never visited, so
        // its vector is never needed.
        if node.vector.is_empty() {
            node.vector = store.document_vector(node.id).await?;
            if node.vector.is_empty() {
                continue;
            }
        }
        visit(node)?;
    }
    Ok(true)
}
