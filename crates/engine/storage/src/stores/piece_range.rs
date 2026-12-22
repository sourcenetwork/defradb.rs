//! A byte range of a value read through its piece list and piece store.
//!
//! The list turns the range into the pieces under it, and each piece is read
//! with `read_range` for only the bytes the range keeps, so a range read holds
//! one piece at a time and reads no piece the range does not cover.

use std::sync::Arc;

use pieces::{PieceHash, PieceList, Region};
use thiserror::Error;

use crate::corekv::RangeFailure;
use crate::stores::piece_store::PieceStore;

/// What a value range read is refused for.
#[derive(Debug, Error)]
pub enum RangeError {
    /// The range starts at or past the value's end.
    #[error("range starts at {offset}, at or past the value's {size} bytes")]
    PastEnd {
        /// Where the range starts.
        offset: u64,
        /// The value's length.
        size: u64,
    },
    /// A piece the range covers is not stored.
    #[error("value piece {index} ({hash}) is missing")]
    MissingPiece {
        /// The piece's place in the list.
        index: usize,
        /// The hash the list names the piece by.
        hash: PieceHash,
    },
    /// The piece store returned fewer bytes than the list claims the piece holds.
    #[error("value piece {index} ({hash}) gave {found} bytes over {expected} asked")]
    ShortPiece {
        /// The piece's place in the list.
        index: usize,
        /// The hash the list names the piece by.
        hash: PieceHash,
        /// The bytes the list's entry asked the piece for.
        expected: usize,
        /// The bytes the store returned.
        found: usize,
    },
}

impl From<RangeError> for crate::Error {
    fn from(error: RangeError) -> Self {
        let facts = (std::mem::discriminant(&error), error.to_string());
        Self::Range(Arc::new(RangeFailure::new(error, facts)))
    }
}

/// A value read by range: its piece list and the store the pieces live in.
pub struct ValueRange {
    pieces: PieceStore,
    list: PieceList,
}

impl ValueRange {
    /// The value `list` describes, its pieces in `pieces`.
    pub fn new(pieces: PieceStore, list: PieceList) -> Self {
        Self { pieces, list }
    }

    /// The value's length in bytes.
    pub fn size(&self) -> u64 {
        self.list.total_len()
    }

    /// The value's piece list.
    pub fn list(&self) -> &PieceList {
        &self.list
    }

    /// The pieces under `len` bytes from `offset`, in list order.
    ///
    /// A range that starts at or past the end is refused, as one that starts
    /// inside and ends past it is served to the end.
    pub fn chunks(&self, offset: u64, len: u64) -> crate::Result<RangeChunks<'_>> {
        let size = self.list.total_len();
        // An empty value answers the empty range at its start, as a non-empty
        // one does, so a caller handles both the same way.
        if size == 0 && offset == 0 && len == 0 {
            return Ok(RangeChunks {
                pieces: &self.pieces,
                list: &self.list,
                region: None,
                index: 0,
            });
        }
        if offset >= size {
            return Err(RangeError::PastEnd { offset, size }.into());
        }
        let region = self.list.range(offset, len);
        let index = region.map_or(0, |region| region.from);
        Ok(RangeChunks {
            pieces: &self.pieces,
            list: &self.list,
            region,
            index,
        })
    }

    /// `len` bytes of the value from `offset`, joined.
    pub async fn read(&self, offset: u64, len: u64) -> crate::Result<Vec<u8>> {
        let mut chunks = self.chunks(offset, len)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = chunks.next().await? {
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

/// The pieces of a range, one at a time, in list order.
pub struct RangeChunks<'a> {
    pieces: &'a PieceStore,
    list: &'a PieceList,
    region: Option<Region>,
    index: usize,
}

impl RangeChunks<'_> {
    /// The next piece's bytes under the range, or `None` once the range is done.
    pub async fn next(&mut self) -> crate::Result<Option<Vec<u8>>> {
        let Some(region) = self.region else {
            return Ok(None);
        };
        if self.index > region.to {
            self.region = None;
            return Ok(None);
        }
        let index = self.index;
        let entry = &self.list.entries()[index];
        let lo = if index == region.from { region.skip } else { 0 };
        let hi = if index == region.to {
            region.keep
        } else {
            entry.len()
        };
        let wanted = (hi - lo) as usize;
        let bytes = match self
            .pieces
            .read_range(entry.hash(), lo as usize..hi as usize)
            .await
        {
            Ok(Some(bytes)) if bytes.len() == wanted => bytes,
            Ok(Some(bytes)) => {
                self.region = None;
                return Err(RangeError::ShortPiece {
                    index,
                    hash: entry.hash(),
                    expected: wanted,
                    found: bytes.len(),
                }
                .into());
            }
            Ok(None) => {
                self.region = None;
                return Err(RangeError::MissingPiece {
                    index,
                    hash: entry.hash(),
                }
                .into());
            }
            // Every error ends the iteration, so no caller can read past it.
            Err(error) => {
                self.region = None;
                return Err(error);
            }
        };
        self.index += 1;
        Ok(Some(bytes))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "piece_range_tests.rs"]
mod tests;
