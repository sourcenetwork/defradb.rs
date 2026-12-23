//! One piece of a value: where it sits in the stream, its bytes, and its hash.

use crate::cutter::MAX_SIZE_CEILING;
use crate::hash::PieceHash;

/// A run of a value's bytes, cut where their content says and addressed by
/// their BLAKE3 hash.
#[derive(Clone, PartialEq, Eq)]
pub struct Piece {
    index: u64,
    offset: u64,
    hash: PieceHash,
    bytes: Vec<u8>,
}

impl Piece {
    /// The piece the cutter makes of `bytes`, which are never empty and never
    /// longer than [`MAX_SIZE_CEILING`].
    pub(crate) fn new(index: u64, offset: u64, bytes: Vec<u8>) -> Self {
        debug_assert!(!bytes.is_empty(), "the cutter emits no empty piece");
        debug_assert!(
            bytes.len() <= MAX_SIZE_CEILING as usize,
            "the cutter cuts no piece past the ceiling"
        );
        Self {
            index,
            offset,
            hash: PieceHash::of(&bytes),
            bytes,
        }
    }

    /// Where in the value's piece list this piece sits, from zero.
    pub fn index(&self) -> u64 {
        self.index
    }

    /// Where in the value's bytes this piece starts.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// How many bytes the piece holds, which is its length in the list.
    pub fn len(&self) -> u32 {
        self.bytes.len() as u32
    }

    /// Whether the piece holds no bytes, which a cutter never emits.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// The BLAKE3 hash of the piece's bytes.
    pub fn hash(&self) -> PieceHash {
        self.hash
    }

    /// The piece's bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl std::fmt::Debug for Piece {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Piece({} at {}+{}, {})",
            self.index,
            self.offset,
            self.bytes.len(),
            self.hash
        )
    }
}
