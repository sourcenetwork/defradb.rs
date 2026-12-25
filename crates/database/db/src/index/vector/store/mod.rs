//! The persistence port, mirroring Go's `hnsw.NodeStore`.
//!
//! The engine never imports a concrete store, so it is testable with no
//! database at all. Any medium can back this: the in-memory store here, or a
//! transactional KV adapter.

pub mod kv;
pub mod memory;

pub use kv::KvNodeStore;
pub use memory::MemoryNodeStore;

use std::ops::ControlFlow;

use bytes::Bytes;
use defra_core::thread_bounds::{MaybeSend, MaybeSendSync};

use crate::index::error::Result;
use crate::index::vector::engine::ann::Admit;

pub use storage::vector::{Meta, Node, NodeId};

/// Where a graph lives.
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait VectorNodeStore: MaybeSendSync {
    /// `None` when no such node has been stored.
    async fn get_node(&self, id: NodeId) -> Result<Option<Node>>;

    /// Advisory graph traversal; no decision may depend on adjacency remaining unchanged.
    async fn get_node_advisory(&self, id: NodeId) -> Result<Option<Node>> {
        self.get_node(id).await
    }

    /// Validate node structure while allowing concurrent adjacency additions.
    async fn get_node_for_links(&self, id: NodeId) -> Result<Option<Node>> {
        self.get_node(id).await
    }

    async fn add_link(&mut self, id: NodeId, layer: usize, neighbor: NodeId) -> Result<()> {
        if let Some(mut node) = self.get_node_for_links(id).await? {
            let links = node
                .layers
                .get_mut(layer)
                .ok_or_else(|| crate::index::error::Error::Other("link layer is absent".into()))?;
            links.retain(|link| *link != id);
            if neighbor != id {
                links.push(neighbor);
            }
            links.sort_unstable();
            links.dedup();
            self.put_node(node).await?;
        }
        Ok(())
    }

    /// Stores `node`, replacing any node with the same id.
    async fn put_node(&mut self, node: Node) -> Result<()>;

    /// Whether this store leaves a node's vector out of its stored value, the
    /// document it indexes being the only copy of it.
    ///
    /// A trained kind asks this to decide what it writes: where the answer is
    /// yes, it stores its nodes without a vector. Where it is no -- an
    /// in-memory store with no documents behind it, or a collection whose
    /// stored documents are not what its index was built from -- the node
    /// keeps the vector, and the layout is what it always was. Reading a node
    /// that holds none fills it in from the document whatever this says.
    fn leaves_vectors_out(&self) -> bool {
        false
    }

    /// [`get_node`](Self::get_node) on the value as stored, with no vector
    /// filled in from the document.
    ///
    /// What a write that must not restate a vector reads: a tombstone keeps
    /// whatever the node held, and putting the node back cannot reintroduce
    /// the copy the layout leaves out.
    async fn get_node_stored(&self, id: NodeId) -> Result<Option<Node>> {
        self.get_node(id).await
    }

    /// `None` when no graph has been built yet, so there is no entry point to
    /// start from.
    async fn get_meta(&self) -> Result<Option<Meta>>;

    /// Advisory routing metadata; a structural replacement must re-read with get_meta.
    async fn get_meta_advisory(&self) -> Result<Option<Meta>> {
        self.get_meta().await
    }

    async fn add_counts(&mut self, live: i64, waste: u64) -> Result<()> {
        if let Some(mut meta) = self.get_meta().await? {
            meta.live = meta.live.saturating_add_signed(live);
            meta.waste = meta.waste.saturating_add(waste);
            self.put_meta(meta).await?;
        }
        Ok(())
    }

    /// Stores `meta`, replacing any previous value.
    async fn put_meta(&mut self, meta: Meta) -> Result<()>;

    /// Visits the live nodes among the first `limit` records in unspecified
    /// order. Returns whether the scan exhausted the store. Tombstones count
    /// toward the budget because they still cost a read.
    async fn scan_nodes(&self, limit: usize, visit: &mut dyn IterateNodesCallback) -> Result<bool>;

    /// [`scan_nodes`](Self::scan_nodes), visiting only the nodes `admit`
    /// takes.
    ///
    /// A store that fills a node's vector in from elsewhere overrides this so
    /// a rejected node costs no fill: a filtered fallback over a corpus the
    /// filter mostly rejects then reads the nodes' records alone, not every
    /// document.
    async fn scan_nodes_admitted(
        &self,
        limit: usize,
        admit: &dyn Admit,
        visit: &mut dyn IterateNodesCallback,
    ) -> Result<bool> {
        self.scan_nodes(limit, &mut |node| {
            if admit.admits(node.id) {
                visit(node)
            } else {
                Ok(())
            }
        })
        .await
    }

    /// Visits every live node.
    async fn iterate_nodes(&self, visit: &mut dyn IterateNodesCallback) -> Result<()> {
        self.scan_nodes(usize::MAX, visit).await?;
        Ok(())
    }

    /// Removes every key of this build: nodes, meta, and every aux kind
    /// beside them. What a rebuild starts from, and what an index drop
    /// leaves behind.
    async fn clear(&mut self) -> Result<()>;

    /// A namespaced blob space private to this index and epoch, for whatever a
    /// kind needs beyond nodes: coarse centroids, codebooks, inverted lists.
    ///
    /// `kind` separates concepts and `key` is the kind's own encoding, so a
    /// kind adds a concept without a port change. Graph-only kinds never call
    /// these.
    async fn get_aux(&self, kind: u8, key: &[u8]) -> Result<Option<Bytes>>;

    /// Advisory read of an auxiliary entry, for a value that only decides
    /// maintenance and never a write. Unlike [`get_aux`](Self::get_aux), a
    /// read-only decision need not conflict with a writer updating the entry.
    async fn get_aux_advisory(&self, kind: u8, key: &[u8]) -> Result<Option<Bytes>> {
        self.get_aux(kind, key).await
    }

    async fn put_aux(&mut self, kind: u8, key: &[u8], value: &[u8]) -> Result<()>;

    /// Adds `delta` to the big-endian `i64` counter at `(kind, key)`, with an
    /// absent entry counting as zero. A store over a database with a merge
    /// operator overrides this with a blind merge operand, so concurrent
    /// increments all commit.
    async fn add_aux_counter(&mut self, kind: u8, key: &[u8], delta: i64) -> Result<()> {
        let current = self
            .get_aux_advisory(kind, key)
            .await?
            .map(|bytes| {
                bytes
                    .as_ref()
                    .try_into()
                    .map(i64::from_be_bytes)
                    .map_err(|_| {
                        crate::index::error::Error::Other(
                            "vector aux counter is not eight bytes".into(),
                        )
                    })
            })
            .transpose()?
            .unwrap_or(0);
        self.put_aux(kind, key, &current.wrapping_add(delta).to_be_bytes())
            .await
    }

    /// Map each live node to one auxiliary entry, writing it before visiting
    /// the next node. Holds one node and one output entry at a time.
    async fn write_aux_from_nodes(
        &mut self,
        kind: u8,
        encode: &mut dyn WriteAuxFromNodesCallback,
    ) -> Result<u64>;

    /// Removes one entry, if it is there. Absent is not an error: a caller
    /// clearing an entry it is not sure exists is the normal case.
    ///
    /// Without this a partitioned kind can only ever add, so a vector that
    /// moves between lists leaves its old entry behind to be found by a later
    /// probe.
    async fn delete_aux(&mut self, kind: u8, key: &[u8]) -> Result<()>;

    /// Visits every entry of `kind` whose key starts with `key_prefix`, in key
    /// order, one at a time.
    async fn iterate_aux(
        &self,
        kind: u8,
        key_prefix: &[u8],
        visit: &mut dyn IterateAuxCallback,
    ) -> Result<()>;

    /// Visits entries until `visit` asks to stop.
    async fn iterate_aux_while(
        &self,
        kind: u8,
        key_prefix: &[u8],
        visit: &mut dyn IterateAuxWhileCallback,
    ) -> Result<()> {
        let mut stopped = false;
        self.iterate_aux(kind, key_prefix, &mut |key: &[u8], value: &[u8]| {
            if !stopped && visit(key, value)?.is_break() {
                stopped = true;
            }
            Ok(())
        })
        .await
    }

    /// Visits the entries of `kind` whose key is `start` or after it, in key
    /// order, until `visit` asks to stop. A long scan resumes from the key
    /// after the last one it saw, holding no cursor in between.
    ///
    /// The default skips the keys before `start` one by one; a store that can
    /// seek overrides it.
    async fn iterate_aux_from(
        &self,
        kind: u8,
        start: &[u8],
        visit: &mut dyn IterateAuxWhileCallback,
    ) -> Result<()> {
        self.iterate_aux_while(kind, b"", &mut |key, value| {
            if key < start {
                return Ok(ControlFlow::Continue(()));
            }
            visit(key, value)
        })
        .await
    }

    /// The newest committed position of this build's pending log in the
    /// transaction's snapshot; 0 before the first append.
    async fn pending_log_head(&self) -> Result<u64>;

    /// Adds `entry` to the pending log, at the position its commit takes.
    async fn append_pending_log(&mut self, entry: &[u8]) -> Result<()>;

    /// The entries this transaction appended and has not committed, oldest
    /// first. No log read shows them, since they take a position only at
    /// commit.
    async fn own_pending_log(&self) -> Result<Vec<Vec<u8>>> {
        Ok(Vec::new())
    }

    /// The entry at `position`; `None` once truncated.
    async fn pending_log_entry(&self, position: u64) -> Result<Option<Bytes>>;

    /// Visits every entry still held, oldest first, with its position, until
    /// `visit` breaks.
    async fn iterate_pending_log(&self, visit: &mut dyn IteratePendingLogCallback) -> Result<()>;

    /// Drops every entry from `from` through `through`, which a merge has
    /// absorbed. The head stays, so positions keep counting.
    async fn truncate_pending_log(&mut self, from: u64, through: u64) -> Result<()>;

    /// The oldest entry still held, `None` when every entry was truncated.
    async fn pending_log_tail(&self) -> Result<Option<u64>>;
}

pub trait IterateNodesCallback: FnMut(Node) -> Result<()> + MaybeSend {}

impl<CallbackImplementation> IterateNodesCallback for CallbackImplementation where
    CallbackImplementation: FnMut(Node) -> Result<()> + MaybeSend + ?Sized
{
}

pub trait WriteAuxFromNodesCallback: FnMut(Node) -> Result<(Vec<u8>, Vec<u8>)> + MaybeSend {}

impl<CallbackImplementation> WriteAuxFromNodesCallback for CallbackImplementation where
    CallbackImplementation: FnMut(Node) -> Result<(Vec<u8>, Vec<u8>)> + MaybeSend + ?Sized
{
}

pub trait IterateAuxCallback: FnMut(&[u8], &[u8]) -> Result<()> + MaybeSend {}

impl<CallbackImplementation> IterateAuxCallback for CallbackImplementation where
    CallbackImplementation: FnMut(&[u8], &[u8]) -> Result<()> + MaybeSend + ?Sized
{
}

pub trait IterateAuxWhileCallback:
    FnMut(&[u8], &[u8]) -> Result<ControlFlow<()>> + MaybeSend
{
}

impl<CallbackImplementation> IterateAuxWhileCallback for CallbackImplementation where
    CallbackImplementation: FnMut(&[u8], &[u8]) -> Result<ControlFlow<()>> + MaybeSend + ?Sized
{
}

pub trait IteratePendingLogCallback:
    FnMut(u64, &[u8]) -> Result<ControlFlow<()>> + MaybeSend
{
}

impl<CallbackImplementation> IteratePendingLogCallback for CallbackImplementation where
    CallbackImplementation: FnMut(u64, &[u8]) -> Result<ControlFlow<()>> + MaybeSend + ?Sized
{
}
