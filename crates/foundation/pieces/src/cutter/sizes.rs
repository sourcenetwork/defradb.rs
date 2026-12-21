//! The three sizes a cutter keeps its pieces between.

use crate::error::{Error, Result};

/// The smallest piece a cutter cuts: below this, a piece's own hash and
/// bookkeeping cost more than the sharing it allows.
pub const MIN_SIZE_FLOOR: u32 = 4 * 1024;

/// The largest piece a cutter cuts.
pub const MAX_SIZE_CEILING: u32 = 4 * 1024 * 1024;

/// How a cutter sizes its pieces: `avg` is what the gear mask is derived from,
/// `min` and `max` the hard limits the cutter skips to and stops at.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PieceSizes {
    min: u32,
    avg: u32,
    max: u32,
}

impl PieceSizes {
    /// 64 KiB at least, 128 KiB on average, 512 KiB at most.
    pub const DEFAULT: Self = Self {
        min: 64 * 1024,
        avg: 128 * 1024,
        max: 512 * 1024,
    };

    /// The sizes `min`/`avg`/`max`, refused unless they are a floor above
    /// [`MIN_SIZE_FLOOR`], a ceiling below [`MAX_SIZE_CEILING`], and in order.
    pub fn new(min: u32, avg: u32, max: u32) -> Result<Self> {
        if min < MIN_SIZE_FLOOR {
            return Err(Error::MinTooSmall {
                min,
                floor: MIN_SIZE_FLOOR,
            });
        }
        if max > MAX_SIZE_CEILING {
            return Err(Error::MaxTooLarge {
                max,
                ceiling: MAX_SIZE_CEILING,
            });
        }
        if min > avg || avg > max {
            return Err(Error::SizesUnordered { min, avg, max });
        }
        Ok(Self { min, avg, max })
    }

    /// The shortest piece the cutter cuts, apart from a stream's last one.
    pub fn min(&self) -> u32 {
        self.min
    }

    /// The length most pieces come out at.
    pub fn avg(&self) -> u32 {
        self.avg
    }

    /// The longest piece the cutter cuts.
    pub fn max(&self) -> u32 {
        self.max
    }
}

impl Default for PieceSizes {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The three sizes a list states, taken as read: what a list may name is the
/// list's business, so a peer's list is decodable without trusting its numbers.
/// This is not a [`PieceSizes`] and never becomes one without [`ListedSizes::checked`],
/// so a size triple that reached here from bytes cannot reach a cutter.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ListedSizes {
    min: u32,
    avg: u32,
    max: u32,
}

impl ListedSizes {
    /// The sizes a list states, whatever they are.
    pub const fn new(min: u32, avg: u32, max: u32) -> Self {
        Self { min, avg, max }
    }

    /// The sizes as a cutter takes them, refused unless they are a floor above
    /// [`MIN_SIZE_FLOOR`], a ceiling below [`MAX_SIZE_CEILING`], and in order.
    pub fn checked(&self) -> Result<PieceSizes> {
        PieceSizes::new(self.min, self.avg, self.max)
    }

    /// The stated minimum.
    pub fn min(&self) -> u32 {
        self.min
    }

    /// The stated average.
    pub fn avg(&self) -> u32 {
        self.avg
    }

    /// The stated maximum.
    pub fn max(&self) -> u32 {
        self.max
    }
}

impl From<PieceSizes> for ListedSizes {
    fn from(sizes: PieceSizes) -> Self {
        Self {
            min: sizes.min,
            avg: sizes.avg,
            max: sizes.max,
        }
    }
}

impl PartialEq<PieceSizes> for ListedSizes {
    fn eq(&self, sizes: &PieceSizes) -> bool {
        self.min == sizes.min && self.avg == sizes.avg && self.max == sizes.max
    }
}

impl std::fmt::Debug for ListedSizes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ListedSizes({}/{}/{})", self.min, self.avg, self.max)
    }
}

/// The base-two exponent of `avg`, rounded with integer arithmetic so every
/// machine rounds alike; [`PieceSizes`] keeps it inside [`MASKS`](super::gear::MASKS).
pub(super) fn mask_bits(avg: u32) -> u32 {
    let bits = u32::BITS - 1 - avg.leading_zeros();
    let squared = u64::from(avg) * u64::from(avg);
    let midpoint = 1u64 << (2 * bits + 1);
    if squared >= midpoint {
        bits + 1
    } else {
        bits
    }
}

impl std::fmt::Debug for PieceSizes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PieceSizes({}/{}/{})", self.min, self.avg, self.max)
    }
}
