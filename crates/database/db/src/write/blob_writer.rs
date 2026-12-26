//! Writing a `Blob` value a chunk at a time.

use std::collections::VecDeque;

use pieces::{ListRoot, Piece, PieceSizes, PieceWriter, ValueId};
use query::error::QueryError;
use storage::stores::piece_store::PieceStore;

/// How much of a chunk is cut at once, so a large chunk is not held as pieces.
const STEP: usize = 64 * 1024;

/// A value stored in full: its identity and the root of its piece list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrittenBlob {
    pub id: ValueId,
    pub root: ListRoot,
}

/// Cuts a value as its bytes arrive and stores every piece as it closes.
pub struct BlobWriter {
    store: PieceStore,
    writer: PieceWriter<VecDeque<Piece>>,
}

impl BlobWriter {
    pub fn new(store: PieceStore, sizes: PieceSizes) -> crate::error::Result<Self> {
        let writer = PieceWriter::with_sizes(sizes, VecDeque::new())
            .map_err(|error| crate::error::Error::Query(QueryError::BlobCut(error)))?;
        Ok(Self { store, writer })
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

    async fn end(mut self, uploader: Option<&str>) -> crate::error::Result<WrittenBlob> {
        self.store_closed().await?;
        let (id, _, list, mut closed) = self
            .writer
            .finish_with_sink()
            .map_err(|error| crate::error::Error::Query(QueryError::BlobCut(error)))?;
        store_all(&self.store, &mut closed).await?;
        let root = match uploader {
            Some(uploader) => self.store.put_list_uploaded(uploader, id, &list).await?,
            None => self.store.put_list(&list).await?,
        };
        Ok(WrittenBlob { id, root })
    }

    async fn store_closed(&mut self) -> crate::error::Result<()> {
        store_all(&self.store, self.writer.sink_mut()).await
    }
}

/// A piece leaves the queue only once it is stored, so a failed or cancelled
/// put loses nothing.
async fn store_all(store: &PieceStore, closed: &mut VecDeque<Piece>) -> crate::error::Result<()> {
    while let Some(piece) = closed.front() {
        store.put(piece.bytes()).await?;
        closed.pop_front();
    }
    Ok(())
}
