//! A seekable reader over a value's bytes, on top of the range reader.

use crate::stores::piece_range::ValueRange;

/// A position in a value that reads forward through the pieces under it.
pub struct ValueReader<'a> {
    range: &'a ValueRange,
    pos: u64,
}

impl<'a> ValueReader<'a> {
    /// A reader of `range` at its first byte.
    pub fn new(range: &'a ValueRange) -> Self {
        Self { range, pos: 0 }
    }

    /// The value's length in bytes.
    pub fn size(&self) -> u64 {
        self.range.size()
    }

    /// Where the next read starts.
    pub fn position(&self) -> u64 {
        self.pos
    }

    /// Moves the reader to `pos`, which may be at or past the end.
    pub fn seek(&mut self, pos: u64) {
        self.pos = pos;
    }

    /// Reads up to `buf.len()` bytes from the position into `buf`, advancing
    /// it, and answers how many were read: none once at or past the end.
    pub async fn read(&mut self, buf: &mut [u8]) -> crate::Result<usize> {
        let size = self.range.size();
        if self.pos >= size || buf.is_empty() {
            return Ok(0);
        }
        let want = (size - self.pos).min(buf.len() as u64);
        let mut chunks = self.range.chunks(self.pos, want)?;
        let mut filled = 0;
        while let Some(chunk) = chunks.next().await? {
            let take = chunk.len().min(buf.len() - filled);
            buf[filled..filled + take].copy_from_slice(&chunk[..take]);
            filled += take;
            if filled == buf.len() {
                break;
            }
        }
        self.pos += filled as u64;
        Ok(filled)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "piece_reader_tests.rs"]
mod tests;
