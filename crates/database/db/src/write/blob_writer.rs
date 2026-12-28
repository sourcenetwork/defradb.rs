//! Writing a `Blob` value a chunk at a time.

use std::collections::VecDeque;
use std::sync::Arc;

use pieces::{ListRoot, Piece, PieceSizes, PieceWriter, ValueId};
use query::error::QueryError;
use storage::stores::piece_holds::PieceHold;
use storage::stores::piece_store::{PieceStore, COMMIT_BYTES};

/// How much of a chunk is cut at once, so a large chunk is not held as pieces.
const STEP: usize = 64 * 1024;

/// A value stored in full: its identity and the root of its piece list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrittenBlob {
    pub id: ValueId,
    pub root: ListRoot,
}

/// Cuts a value as its bytes arrive and stores its pieces as they close.
pub struct BlobWriter {
    store: PieceStore,
    /// How many bytes of closed pieces wait for others to share a commit.
    hold: usize,
    writer: PieceWriter<VecDeque<Piece>>,
}

impl BlobWriter {
    /// A writer that keeps no closed piece, for a value that arrives slowly.
    pub fn new(store: PieceStore, sizes: PieceSizes) -> crate::error::Result<Self> {
        Self::holding(store, sizes, 0)
    }

    /// A writer for a value the node already holds, with as few commits as it can.
    pub fn in_memory(store: PieceStore, sizes: PieceSizes) -> crate::error::Result<Self> {
        Self::holding(store, sizes, COMMIT_BYTES)
    }

    fn holding(store: PieceStore, sizes: PieceSizes, hold: usize) -> crate::error::Result<Self> {
        let writer = PieceWriter::with_sizes(sizes, VecDeque::new())
            .map_err(|error| crate::error::Error::Query(QueryError::BlobCut(error)))?;
        Ok(Self {
            store: store.for_writer(),
            hold,
            writer,
        })
    }

    /// Keeps what this writer stored from a sweep. Drop it once a version names
    /// the value.
    pub fn pieces_hold(&self) -> Option<Arc<PieceHold>> {
        self.store.hold()
    }

    /// How many bytes of the value this writer took.
    pub fn received(&self) -> u64 {
        self.writer.fed()
    }

    /// Adds `bytes` to the value. [`Self::received`] says how many were taken
    /// when this fails or its future is dropped; the writer can go on from there.
    pub async fn write(&mut self, bytes: &[u8]) -> crate::error::Result<()> {
        self.store_closed().await?;
        for chunk in bytes.chunks(STEP) {
            self.writer
                .write(chunk)
                .map_err(|error| crate::error::Error::Query(QueryError::BlobCut(error)))?;
            self.store_closed().await?;
        }
        Ok(())
    }

    /// Ends the value and stores its list, recording that whoever uploaded it
    /// sent it so that writer may name it.
    pub async fn finish_upload(self, uploader: &str) -> crate::error::Result<WrittenBlob> {
        self.end(Some(uploader)).await
    }

    /// Ends the value and stores its list.
    pub async fn finish(self) -> crate::error::Result<WrittenBlob> {
        self.end(None).await
    }

    async fn end(self, uploader: Option<&str>) -> crate::error::Result<WrittenBlob> {
        let (id, _, list, mut closed) = self
            .writer
            .finish_with_sink()
            .map_err(|error| crate::error::Error::Query(QueryError::BlobCut(error)))?;
        let closed = closed.make_contiguous();
        let root = match uploader {
            Some(uploader) => {
                self.store
                    .put_cut_uploaded(uploader, id, closed, &list)
                    .await?
            }
            None => self.store.put_cut(closed, &list).await?,
        };
        Ok(WrittenBlob { id, root })
    }

    /// Stores closed pieces a full commit at a time. They leave the queue only
    /// once stored, so a failed or cancelled put loses nothing.
    async fn store_closed(&mut self) -> crate::error::Result<()> {
        let closed = self.writer.sink_mut();
        while closed
            .iter()
            .map(|piece| piece.bytes().len())
            .sum::<usize>()
            > self.hold
        {
            let mut held = 0;
            let full = closed
                .iter()
                .take_while(|piece| {
                    held += piece.bytes().len();
                    held <= COMMIT_BYTES
                })
                .count()
                .max(1);
            self.store
                .put_pieces(&closed.make_contiguous()[..full])
                .await?;
            closed.drain(..full);
        }
        Ok(())
    }
}
