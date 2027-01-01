use std::sync::Arc;

use db::write::blob_stream::BlobStream;
use kovan_map::HopscotchMap;
use kovan_queue::seg_queue::SegQueue;
use rapidhash::fast::RandomState;
use regolith::sync::Lazy;

use super::NodeHandle;

/// Type alias for blob writer handles.
pub type BlobWriterHandle = usize;

/// An open blob writer. The queue hands the stream to one call at a time, and
/// by value: the map keeps a removed entry for a while, and a stream left in it
/// would hold a closed node's store.
pub struct BlobWriterState {
    node: NodeHandle,
    stream: SegQueue<BlobStream>,
}

impl BlobWriterState {
    /// The stream, unless another call is using it.
    pub fn take(&self) -> Option<BlobStream> {
        self.stream.pop()
    }
}

/// Global registry of open blob writers.
pub struct BlobWriterRegistry {
    writers: HopscotchMap<BlobWriterHandle, Arc<BlobWriterState>, RandomState>,
}

impl BlobWriterRegistry {
    fn new() -> Self {
        Self {
            writers: HopscotchMap::with_hasher(RandomState::default()),
        }
    }

    /// Insert an open writer and return its handle.
    pub fn insert(&self, node: NodeHandle, stream: BlobStream) -> BlobWriterHandle {
        let state = BlobWriterState {
            node,
            stream: SegQueue::new(),
        };
        state.stream.push(stream);
        let handle = super::handle::next_handle();
        self.writers.insert(handle, Arc::new(state));
        handle
    }

    /// The writer a handle names, if it names one.
    pub fn get(&self, handle: BlobWriterHandle) -> Option<Arc<BlobWriterState>> {
        self.writers.get(&handle)
    }

    /// Hands the stream back after a call that used it.
    pub fn give_back(&self, handle: BlobWriterHandle, state: &BlobWriterState, stream: BlobStream) {
        state.stream.push(stream);
        // Closed while the call ran: that close found no stream to drop.
        if self.writers.get(&handle).is_none() {
            drop(state.take());
        }
    }

    /// Forget a writer and drop its value.
    pub fn remove(&self, handle: BlobWriterHandle) {
        if let Some(state) = self.writers.remove(&handle) {
            drop(state.take());
        }
    }

    /// Remove every writer of a node, as the node closes.
    pub fn remove_for_node(&self, node: NodeHandle) {
        let handles: Vec<BlobWriterHandle> = self
            .writers
            .iter()
            .filter(|(_, state)| state.node == node)
            .map(|(handle, _)| handle)
            .collect();
        for handle in handles {
            self.remove(handle);
        }
    }
}

/// Global blob writer registry.
pub static BLOB_WRITERS: Lazy<BlobWriterRegistry> = Lazy::new(BlobWriterRegistry::new);
