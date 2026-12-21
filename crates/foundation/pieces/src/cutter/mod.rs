//! The streaming cutter: bytes in, pieces out, cut where their content says.

mod gear;
mod sizes;
mod spec;

pub use sizes::{ListedSizes, PieceSizes, MAX_SIZE_CEILING, MIN_SIZE_FLOOR};
pub(crate) use spec::CutSpecWire;
pub use spec::{CutSpec, CUTTER_FASTCDC, GEAR_FASTCDC_2020, NORMALIZATION_L1};

use gear::{GEAR, MASKS};
use sizes::mask_bits;

use crate::error::Result;
use crate::piece::Piece;

/// Which cutting rule a cutter runs; a moved boundary is a new version, not a silent change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutterVersion {
    /// FastCDC 2020 at normalization level 1 over the gear table fixed here.
    V1,
}

impl CutterVersion {
    pub fn name(&self) -> &'static str {
        match self {
            Self::V1 => CUTTER_FASTCDC,
        }
    }

    pub fn normalization(&self) -> u32 {
        match self {
            Self::V1 => NORMALIZATION_L1,
        }
    }

    pub fn gear(&self) -> &'static str {
        match self {
            Self::V1 => GEAR_FASTCDC_2020,
        }
    }
}

/// A cutter with its boundaries fixed: the same bytes cut the same way,
/// whatever slices they arrive in.
pub struct PieceCutter {
    spec: CutSpec,
    version: CutterVersion,
    sizes: PieceSizes,
    mask_s: u64,
    mask_l: u64,
    mask_s_ls: u64,
    mask_l_ls: u64,
    /// The current piece's bytes, never more than `sizes.max` of them.
    buf: Vec<u8>,
    /// The gear hash from the minimum size on, and the byte pair `index` reads.
    hash: u64,
    index: usize,
    /// How many pieces have gone out, and how many bytes of the stream.
    count: u64,
    offset: u64,
}

impl PieceCutter {
    /// A cutter cutting pieces between `sizes`, as FastCDC version 1 does.
    pub fn new(sizes: PieceSizes) -> Self {
        Self::cutting(CutSpec::fastcdc_v1(sizes), sizes, CutterVersion::V1)
    }

    /// The cutter a list's spec names, so a stored value is cut again the same way.
    pub fn for_spec(spec: &CutSpec) -> Result<Self> {
        spec.cutter()
    }

    /// A cutter for a rule and spec this build has, past the spec's checks.
    /// `sizes` are the spec's, already taken through [`PieceSizes::new`], so a
    /// cutter is never built at sizes a decoded list could name and this build
    /// cannot cut.
    pub(super) fn cutting(spec: CutSpec, sizes: PieceSizes, version: CutterVersion) -> Self {
        let bits = mask_bits(sizes.avg());
        let mask_s = MASKS[(bits + 1) as usize];
        let mask_l = MASKS[(bits - 1) as usize];
        Self {
            spec,
            version,
            sizes,
            mask_s,
            mask_l,
            mask_s_ls: mask_s << 1,
            mask_l_ls: mask_l << 1,
            buf: Vec::with_capacity(sizes.max() as usize),
            hash: 0,
            index: sizes.min() as usize / 2,
            count: 0,
            offset: 0,
        }
    }

    /// The sizes this cutter cuts between.
    pub fn sizes(&self) -> PieceSizes {
        self.sizes
    }

    /// The cutting rule this cutter runs, which names the algorithm and its
    /// gear table.
    pub fn version(&self) -> CutterVersion {
        self.version
    }

    /// The spec this cutter cuts to, which the list it feeds records.
    pub fn spec(&self) -> &CutSpec {
        &self.spec
    }

    /// How many bytes of the stream the cutter holds: the current piece, never
    /// more than its maximum size.
    pub fn held(&self) -> usize {
        self.buf.len()
    }

    /// Adds `bytes` to the stream and returns every piece they complete: every
    /// boundary the held bytes already hold, not just the first, so a sink sees
    /// a piece the moment it is closed however the stream is sliced.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Piece> {
        let mut out = Vec::new();
        let mut rest = bytes;
        loop {
            if !rest.is_empty() {
                let room = self.sizes.max() as usize - self.buf.len();
                let take = room.min(rest.len());
                self.buf.extend_from_slice(&rest[..take]);
                rest = &rest[take..];
            }
            match self.scan() {
                Some(len) => out.push(self.emit(len)),
                // no boundary below the maximum, so the piece closes full
                None if self.buf.len() == self.sizes.max() as usize => {
                    out.push(self.emit(self.buf.len()));
                }
                // nothing left to close until more bytes arrive
                None => return out,
            }
        }
    }

    /// Ends the stream and returns the pieces left: the last may be short.
    pub fn finish(&mut self) -> Vec<Piece> {
        let mut out = Vec::new();
        while !self.buf.is_empty() {
            let len = match self.scan() {
                Some(len) => len,
                None => self.buf.len(),
            };
            out.push(self.emit(len));
        }
        out
    }

    /// Cuts `bytes` in one call, as if pushed in one slice.
    pub fn cut(bytes: &[u8], sizes: PieceSizes) -> Vec<Piece> {
        let mut cutter = Self::new(sizes);
        let mut pieces = cutter.push(bytes);
        pieces.extend(cutter.finish());
        pieces
    }

    /// Where the held bytes end a piece, once they are past the minimum.
    fn scan(&mut self) -> Option<usize> {
        let held = self.buf.len();
        if held <= self.sizes.min() as usize {
            return None;
        }
        let remaining = held.min(self.sizes.max() as usize);
        let center = remaining.min(self.sizes.avg() as usize);
        loop {
            // the pair is only read once both bytes are held, so it cannot
            // index past the buffer
            let at = self.index * 2;
            if at + 1 >= held {
                return None;
            }
            let (sparse, dense) = if self.index < center / 2 {
                (self.mask_s_ls, self.mask_s)
            } else if self.index < remaining / 2 {
                (self.mask_l_ls, self.mask_l)
            } else {
                return None;
            };
            self.hash = (self.hash << 2).wrapping_add(GEAR[self.buf[at] as usize] << 1);
            if self.hash & sparse == 0 {
                return Some(at);
            }
            self.hash = self.hash.wrapping_add(GEAR[self.buf[at + 1] as usize]);
            if self.hash & dense == 0 {
                return Some(at + 1);
            }
            self.index += 1;
        }
    }

    /// Takes the first `len` bytes off the buffer as the next piece, giving the
    /// piece exactly its own bytes and keeping the cutter's one allocation.
    fn emit(&mut self, len: usize) -> Piece {
        debug_assert!(len <= self.buf.len(), "a piece is cut from held bytes");
        let bytes = self.buf[..len].to_vec();
        self.buf.copy_within(len.., 0);
        self.buf.truncate(self.buf.len() - len);
        let piece = Piece::new(self.count, self.offset, bytes);
        self.count += 1;
        self.offset += len as u64;
        self.hash = 0;
        self.index = self.sizes.min() as usize / 2;
        piece
    }
}

impl Default for PieceCutter {
    fn default() -> Self {
        Self::new(PieceSizes::DEFAULT)
    }
}
