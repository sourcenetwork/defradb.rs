//! Where each piece of a value starts: the offset arithmetic of a list.

use crate::list::Region;

/// Every piece's length, and every piece's start, so a byte or a range maps to
/// the pieces that hold it without walking the list.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Offsets {
    /// The first `n` pieces hold `ends[n - 1]` bytes between them.
    ends: Vec<u64>,
}

impl Offsets {
    /// Adds a piece of `len` bytes at the end.
    pub fn push(&mut self, len: u32) {
        let end = self.total() + u64::from(len);
        self.ends.push(end);
    }

    /// How many bytes the pieces hold together.
    pub fn total(&self) -> u64 {
        self.ends.last().copied().unwrap_or(0)
    }

    /// The piece holding the byte at `offset`, and where inside the piece the
    /// byte is. `None` once `offset` is at or past the end.
    pub fn locate(&self, offset: u64) -> Option<(usize, u32)> {
        if offset >= self.total() {
            return None;
        }
        let index = self.ends.partition_point(|&end| end <= offset);
        let start = if index == 0 { 0 } else { self.ends[index - 1] };
        Some((index, (offset - start) as u32))
    }

    /// The pieces covering `len` bytes from `offset`: `None` for an empty
    /// range, one that starts at or past the end, or a value with no pieces.
    /// A range that runs past the end stops at it.
    pub fn range(&self, offset: u64, len: u64) -> Option<Region> {
        let total = self.total();
        if len == 0 || offset >= total {
            return None;
        }
        let start = offset;
        let end = total.min(offset.saturating_add(len));
        let (from, skip) = self.locate(start)?;
        let (to, _) = self.locate(end - 1)?;
        let to_start = if to == 0 { 0 } else { self.ends[to - 1] };
        Some(Region {
            from,
            to,
            skip,
            keep: (end - to_start) as u32,
        })
    }
}

impl std::fmt::Debug for Offsets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Offsets({} pieces, {} bytes)",
            self.ends.len(),
            self.total()
        )
    }
}
