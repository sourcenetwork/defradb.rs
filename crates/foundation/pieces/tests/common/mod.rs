//! What the tests share: deterministic byte streams the cut points can be
//! pinned against, and cuts made in one call.

#![allow(dead_code)]

use pieces::{Piece, PieceCutter, PieceHash, PieceSizes};

/// The sizes the cut tests use: small enough that a few hundred kilobytes
/// exercise every boundary, large enough to keep the cuts well spread.
pub fn sizes() -> PieceSizes {
    PieceSizes::new(4 * 1024, 8 * 1024, 32 * 1024).expect("sizes above the floor and in order")
}

/// SplitMix64: a stream that is the same on every machine and every run, so a
/// failing boundary replays exactly.
pub struct Stream(u64);

impl Stream {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(len);
        while bytes.len() < len {
            bytes.extend_from_slice(&self.next_u64().to_le_bytes());
        }
        bytes.truncate(len);
        bytes
    }
}

/// `len` bytes of noise: nothing a cutter can skip over.
pub fn noise(len: usize) -> Vec<u8> {
    Stream::new(0x5eed).bytes(len)
}

/// `len` bytes of prose-like repetition: short cycles give the gear hash
/// plenty of repeated windows to fall into.
pub fn prose(len: usize) -> Vec<u8> {
    let words = [
        "the", "piece", "list", "cuts", "where", "content", "says", "and", "hash", "each",
    ];
    let mut bytes = Vec::with_capacity(len);
    let mut n = 0u64;
    while bytes.len() < len {
        bytes.extend_from_slice(words[(n % words.len() as u64) as usize].as_bytes());
        bytes.push(b' ');
        n = n.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    }
    bytes.truncate(len);
    bytes
}

/// The pieces of `bytes` cut in one call.
pub fn cut(bytes: &[u8], sizes: PieceSizes) -> Vec<Piece> {
    PieceCutter::cut(bytes, sizes)
}

/// The lengths of `pieces`, in order.
pub fn lengths(pieces: &[Piece]) -> Vec<u32> {
    pieces.iter().map(Piece::len).collect()
}

/// The hashes of `pieces`, in order.
pub fn hashes(pieces: &[Piece]) -> Vec<PieceHash> {
    pieces.iter().map(Piece::hash).collect()
}

/// Every piece's bytes joined back together.
pub fn joined(pieces: &[Piece]) -> Vec<u8> {
    pieces
        .iter()
        .flat_map(|piece| piece.bytes())
        .copied()
        .collect()
}
