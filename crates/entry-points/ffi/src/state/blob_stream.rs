use std::sync::Arc;

use db::write::blob_writer::WrittenBlob;
use defra_node::{BlobEdit, BlobSeekReader, BlobStream};
use kovan_map::HopscotchMap;
use kovan_queue::seg_queue::SegQueue;
use rapidhash::fast::RandomState;
use regolith::sync::Lazy;

use super::NodeHandle;

/// The handle of an open blob writer or reader.
pub type BlobStreamHandle = usize;

/// An open blob writer or reader. The queue hands the stream to one call at a
/// time, and by value: the map keeps a removed entry for a while, and a stream
/// left in it would hold a closed node's store.
pub struct BlobStreamState<S> {
    node: NodeHandle,
    stream: SegQueue<S>,
}

impl<S> BlobStreamState<S> {
    /// The stream, unless another call is using it.
    pub fn take(&self) -> Option<S> {
        self.stream.pop()
    }
}

/// The open blob writers, or the open readers, of the process.
pub struct BlobStreamRegistry<S>
where
    S: Send + 'static,
{
    streams: HopscotchMap<BlobStreamHandle, Arc<BlobStreamState<S>>, RandomState>,
}

impl<S> BlobStreamRegistry<S>
where
    S: Send + 'static,
{
    fn new() -> Self {
        Self {
            streams: HopscotchMap::with_hasher(RandomState::default()),
        }
    }

    /// Insert an open stream and return its handle.
    pub fn insert(&self, node: NodeHandle, stream: S) -> BlobStreamHandle {
        let state = BlobStreamState {
            node,
            stream: SegQueue::new(),
        };
        state.stream.push(stream);
        let handle = super::handle::next_handle();
        self.streams.insert(handle, Arc::new(state));
        handle
    }

    /// The stream a handle names, if it names one.
    pub fn get(&self, handle: BlobStreamHandle) -> Option<Arc<BlobStreamState<S>>> {
        self.streams.get(&handle)
    }

    /// Hands the stream back after a call that used it.
    pub fn give_back(&self, handle: BlobStreamHandle, state: &BlobStreamState<S>, stream: S) {
        state.stream.push(stream);
        // Closed while the call ran: that close found no stream to drop.
        if self.streams.get(&handle).is_none() {
            drop(state.take());
        }
    }

    /// Forget a stream and drop it.
    pub fn remove(&self, handle: BlobStreamHandle) {
        if let Some(state) = self.streams.remove(&handle) {
            drop(state.take());
        }
    }

    /// Remove every stream of a node, as the node closes.
    pub fn remove_for_node(&self, node: NodeHandle) {
        let handles: Vec<BlobStreamHandle> = self
            .streams
            .iter()
            .filter(|(_, state)| state.node == node)
            .map(|(handle, _)| handle)
            .collect();
        for handle in handles {
            self.remove(handle);
        }
    }
}

/// The open blob writers.
pub static BLOB_WRITERS: Lazy<BlobStreamRegistry<OpenBlob>> = Lazy::new(BlobStreamRegistry::new);

/// The open blob readers.
pub static BLOB_READERS: Lazy<BlobStreamRegistry<BlobSeekReader>> =
    Lazy::new(BlobStreamRegistry::new);

/// An open writer: of a new value, or of one made from a stored value.
pub enum OpenBlob {
    New(Box<BlobStream>),
    Edit(Box<BlobEdit>),
}

impl OpenBlob {
    pub(crate) async fn write(&mut self, chunk: Vec<u8>) -> db::Result<()> {
        match self {
            Self::New(stream) => stream.write(chunk).await,
            Self::Edit(edit) => edit.write(chunk).await,
        }
    }

    pub(crate) async fn finish(self) -> db::Result<WrittenBlob> {
        match self {
            Self::New(stream) => stream.finish().await,
            Self::Edit(edit) => edit.finish().await,
        }
    }
}
