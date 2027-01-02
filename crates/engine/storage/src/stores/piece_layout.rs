//! How a piece's bytes are laid out under its keys: whole under its piece key,
//! or a header there and parts under the piece's part keys.
//!
//! Every value under a piece key is tagged, so a small whole piece is never
//! mistaken for a header.

use std::ops::Range;

use pieces::{PieceHash, MAX_SIZE_CEILING};
use thiserror::Error;

/// The version of the whole-value tag and of the part header.
const VERSION: u8 = 1;
/// The tag of a piece stored whole under its piece key.
const WHOLE: u8 = 0x00;
/// The tag of a part header stored under its piece key.
const HEADER: u8 = 0x01;
/// The version and tag bytes a stored piece starts with.
pub(crate) const TAG_LEN: usize = 2;

/// The bytes each part holds and the longest piece stored whole, a format constant.
pub const PART_LEN: usize = 192 * 1024;

/// The longest piece stored whole, the format's part length, its tag outside it.
pub const CAP: usize = PART_LEN;

/// The longest piece there is, past which bytes are no piece.
pub const MAX_PIECE_LEN: usize = MAX_SIZE_CEILING as usize;

/// What a piece's stored bytes are refused for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum LayoutError {
    /// The bytes name a format version this code does not write.
    #[error("piece layout version {0}")]
    Version(u8),
    /// The bytes end before the tag, a varint or its terminating byte.
    #[error("piece layout truncated")]
    Truncated,
    /// Bytes follow a header that names nothing.
    #[error("{0} trailing bytes after a piece header")]
    Trailing(usize),
    /// A varint sets bits above a `u64`, or continues past it.
    #[error("varint overflows a u64")]
    Overflow,
    /// A varint in more bytes than its value takes, which would let two byte
    /// strings name one piece and hash to two keys.
    #[error("a piece header varint is not the shortest encoding of its value")]
    VarintNotMinimal,
    /// A header names a part length of zero, which names no boundary.
    #[error("a piece header names a part length of zero")]
    ZeroPartLen,
    /// A header names a part length this format does not write, so its parts
    /// are not the bytes a piece is cut into.
    #[error("a piece header names {} byte parts, not {} a part", .0, PART_LEN)]
    PartLen(u64),
    /// A header names a length this format stores whole.
    #[error("a piece header names {0} bytes, which fit under one key")]
    Whole(usize),
    /// A piece over the cap stored whole, or over the longest piece split.
    #[error("a piece of {len} bytes is over the {ceiling} its stored form allows")]
    TooBig { len: u64, ceiling: usize },
    /// The bytes are tagged as a value, not a header.
    #[error("bytes are a whole piece, not a piece header")]
    NotHeader,
    /// The bytes are tagged as a header, not a value.
    #[error("bytes are a piece header, not a whole piece")]
    NotWhole,
    /// A length that does not fit this machine.
    #[error("{0} bytes name more than this machine holds")]
    TooLong(u64),
}

/// The CID bytes a piece's keys are named by
/// ([`piece_keys`](super::piece_keys)): CIDv1, raw codec, BLAKE3-256.
pub fn cid_bytes(hash: &PieceHash) -> Vec<u8> {
    hash.to_cid().to_bytes()
}

/// Where a piece of `len` bytes is written: whole up to [`PART_LEN`], split past it.
pub fn place(len: usize) -> Placement {
    place_at(len, PART_LEN)
}

/// Where a piece of `len` bytes is written with `part_len` byte parts.
fn place_at(len: usize, part_len: usize) -> Placement {
    if fits_whole(len, part_len) {
        return Placement::Whole;
    }
    let count = part_count(len, part_len);
    Placement::from_header(Header {
        len,
        part_len,
        count,
    })
}

/// What a split piece's header names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// The length of the piece the parts make up.
    pub len: usize,
    /// The bytes each part but the last holds.
    pub part_len: usize,
    /// How many parts there are.
    pub count: u32,
}

impl Header {
    /// The bytes the header is stored as under the piece's key.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = vec![VERSION, HEADER];
        push_leb128(&mut bytes, self.len as u64);
        push_leb128(&mut bytes, self.part_len as u64);
        bytes
    }
}

/// The header of a piece stored in parts, `None` for one stored whole.
pub fn parts_of(stored: &[u8]) -> crate::Result<Option<Header>> {
    match decode_header(stored) {
        Ok(header) => Ok(Some(header)),
        Err(LayoutError::NotHeader) => Ok(None),
        Err(error) => Err(super::piece_store::PieceError::Layout(error).into()),
    }
}

/// The header `bytes` name, refused unless every field names parts this format
/// stores.
pub(crate) fn decode_header(bytes: &[u8]) -> Result<Header, LayoutError> {
    let Some((&version, rest)) = bytes.split_first() else {
        return Err(LayoutError::Truncated);
    };
    if version != VERSION {
        return Err(LayoutError::Version(version));
    }
    let Some((&tag, rest)) = rest.split_first() else {
        return Err(LayoutError::Truncated);
    };
    if tag != HEADER {
        return Err(LayoutError::NotHeader);
    }
    let (len, used) = read_leb128(rest)?;
    let (part_len, used_more) = read_leb128(&rest[used..])?;
    let trailing = rest.len() - used - used_more;
    if trailing > 0 {
        return Err(LayoutError::Trailing(trailing));
    }
    if part_len == 0 {
        return Err(LayoutError::ZeroPartLen);
    }
    if part_len != PART_LEN as u64 {
        return Err(LayoutError::PartLen(part_len));
    }
    if len > MAX_PIECE_LEN as u64 {
        return Err(LayoutError::TooBig {
            len,
            ceiling: MAX_PIECE_LEN,
        });
    }
    let len = usize::try_from(len).map_err(|_| LayoutError::TooLong(len))?;
    if fits_whole(len, PART_LEN) {
        return Err(LayoutError::Whole(len));
    }
    Ok(Header {
        len,
        part_len: PART_LEN,
        count: part_count(len, PART_LEN),
    })
}

/// `value` as it is stored whole under its piece key.
pub fn encode_whole(value: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(TAG_LEN + value.len());
    bytes.extend_from_slice(&[VERSION, WHOLE]);
    bytes.extend_from_slice(value);
    bytes
}

/// The value stored whole in `bytes`, if they are one.
pub(crate) fn decode_whole(bytes: &[u8]) -> Result<&[u8], LayoutError> {
    let Some((&version, rest)) = bytes.split_first() else {
        return Err(LayoutError::Truncated);
    };
    if version != VERSION {
        return Err(LayoutError::Version(version));
    }
    let Some((&tag, value)) = rest.split_first() else {
        return Err(LayoutError::Truncated);
    };
    if tag != WHOLE {
        return Err(LayoutError::NotWhole);
    }
    if value.len() > CAP {
        return Err(LayoutError::TooBig {
            len: value.len() as u64,
            ceiling: CAP,
        });
    }
    Ok(value)
}

/// Where a put of a piece of `len` bytes writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// The tagged piece under its piece key.
    Whole,
    /// A header under the piece key, part `i` of the piece under part key `i`,
    /// covering bytes `i * part_len .. min((i + 1) * part_len, len)`.
    Parts {
        /// The length of the piece the parts make up.
        len: usize,
        /// The bytes each part but the last holds.
        part_len: usize,
        /// How many parts there are.
        count: u32,
    },
}

impl Placement {
    /// The placement a stored header names. A reader builds it from the fields
    /// the header was decoded into, so it re-encodes nothing it does not write.
    pub fn from_header(header: Header) -> Self {
        Self::Parts {
            len: header.len,
            part_len: header.part_len,
            count: header.count,
        }
    }

    /// The header a put of this placement stores under the piece key, or `None`
    /// for a piece stored whole.
    pub fn header(&self) -> Option<Header> {
        let Self::Parts {
            len,
            part_len,
            count,
        } = self
        else {
            return None;
        };
        Some(Header {
            len: *len,
            part_len: *part_len,
            count: *count,
        })
    }

    /// The part indices that hold the piece's bytes `start..end`; a whole piece
    /// has no parts, so its range is empty, as does a placement whose parts
    /// are zero bytes long.
    pub fn parts_for_range(&self, start: usize, end: usize) -> Range<u32> {
        let Self::Parts {
            len,
            part_len,
            count,
            ..
        } = self
        else {
            return 0..0;
        };
        if *part_len == 0 {
            return 0..0;
        }
        let start = start.min(*len);
        let end = end.min(*len);
        if start >= end {
            return 0..0;
        }
        let first = (start / part_len) as u32;
        let last = ((end - 1) / part_len) as u32;
        first..(last + 1).min(*count)
    }

    /// The piece's bytes part `index` holds; a whole piece holds none, and a
    /// placement of zero-byte parts holds none either.
    pub fn part_bytes(&self, index: u32) -> Range<usize> {
        let Self::Parts {
            len,
            part_len,
            count,
            ..
        } = self
        else {
            return 0..0;
        };
        if *part_len == 0 || index >= *count {
            return 0..0;
        }
        let at = index as usize * part_len;
        at..(at + part_len).min(*len)
    }

    /// The parts holding the piece's bytes `start..end`, each with the bytes of
    /// `start..end` it holds; empty when the placement has no parts.
    pub fn slices_for_range(
        &self,
        start: usize,
        end: usize,
    ) -> impl Iterator<Item = (u32, Range<usize>)> + '_ {
        let (len, part_len) = match self {
            Self::Whole => (0, 1),
            Self::Parts { len, part_len, .. } => (*len, *part_len),
        };
        let end = end.min(len);
        let indices = self.parts_for_range(start, end);
        indices.map(move |index| {
            let at = index as usize * part_len;
            (index, start.max(at)..end.min(at + part_len))
        })
    }
}

/// Whether a piece of `len` bytes is stored whole: its tag is not counted.
fn fits_whole(len: usize, part_len: usize) -> bool {
    len <= part_len
}

/// How many parts a piece of `len` bytes has at `part_len` bytes a part.
fn part_count(len: usize, part_len: usize) -> u32 {
    u32::try_from(len.div_ceil(part_len.max(1))).unwrap_or(u32::MAX)
}

/// Appends `value` as an unsigned LEB128 varint.
fn push_leb128(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// The varint `bytes` start with, and how many bytes it takes. Only the
/// shortest encoding is a varint, so a padded one is refused.
fn read_leb128(bytes: &[u8]) -> Result<(u64, usize), LayoutError> {
    let mut value = 0u64;
    let mut shift = 0u32;
    for (at, byte) in bytes.iter().copied().enumerate() {
        let bits = u64::from(byte & 0x7f);
        if shift > 63 || (shift == 63 && bits > 1) {
            return Err(LayoutError::Overflow);
        }
        value |= bits << shift;
        if byte & 0x80 == 0 {
            if at > 0 && byte == 0 {
                return Err(LayoutError::VarintNotMinimal);
            }
            return Ok((value, at + 1));
        }
        shift += 7;
    }
    Err(LayoutError::Truncated)
}

#[cfg(test)]
#[path = "piece_layout_tests.rs"]
mod tests;
