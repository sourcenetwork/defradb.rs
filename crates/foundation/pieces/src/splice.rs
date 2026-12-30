//! A new value cut from an old one, reading only the pieces around the change.

use std::ops::Range;

use crate::cutter::PieceCutter;
use crate::error::{Error, Result};
use crate::list::PieceList;
use crate::piece::Piece;

/// The bytes after a piece the cutter looks at before it closes the piece.
const LOOKAHEAD: u64 = 2;

/// Cuts `old[..at]`, then new bytes, then `old[resume..]`, as one cut of the whole would.
///
/// Write the bytes of [`lead`](Self::lead), then the new ones, then feed what
/// [`wants`](Self::wants) names until it names nothing.
pub struct PieceSplice {
    old: PieceList,
    list: PieceList,
    cutter: PieceCutter,
    lead: Range<u64>,
    written: u64,
    resume: u64,
    /// The next old byte to feed.
    next: u64,
}

impl PieceSplice {
    /// Refused when `at > resume` or `resume` is past the end of `old`.
    pub fn new(old: PieceList, at: u64, resume: u64) -> Result<Self> {
        let total = old.total_len();
        if at > resume || resume > total {
            return Err(Error::SpliceOutside { at, resume, total });
        }
        // A piece this close to the change may close elsewhere, so it is cut again.
        let keep = at
            .checked_sub(LOOKAHEAD)
            .and_then(|seen| old.locate(seen))
            .map_or(0, |(piece, _)| piece);
        let mut list = PieceList::with_spec(old.spec().clone());
        for entry in &old.entries()[..keep] {
            list.push(entry.hash(), entry.len())?;
        }
        Ok(Self {
            cutter: PieceCutter::for_spec(old.spec())?,
            lead: list.total_len()..at,
            old,
            list,
            written: 0,
            resume,
            next: resume,
        })
    }

    /// The old bytes to write before the new ones.
    pub fn lead(&self) -> Range<u64> {
        self.lead.clone()
    }

    /// Adds bytes of the lead or new ones and returns the pieces they close.
    pub fn write(&mut self, bytes: &[u8]) -> Result<Vec<Piece>> {
        if self.next != self.resume {
            return Err(Error::SpliceFed);
        }
        self.written += bytes.len() as u64;
        self.push(bytes)
    }

    /// The old bytes to feed next, `None` once the rest of the old pieces stay.
    pub fn wants(&self) -> Option<Range<u64>> {
        if self.rest().is_some() {
            return None;
        }
        let (piece, skip) = self.old.locate(self.next)?;
        let left = self.old.entries()[piece].len() - skip;
        Some(self.next..self.next + u64::from(left))
    }

    /// Adds the old bytes [`wants`](Self::wants) named and returns the pieces they close.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Piece>> {
        let want = self.wants().map_or(0, |range| range.end - range.start);
        let got = bytes.len() as u64;
        if got != want {
            return Err(Error::SpliceFeed { got, want });
        }
        self.next += got;
        self.push(bytes)
    }

    /// The pieces still open and the new value's list.
    pub fn finish(mut self) -> Result<(Vec<Piece>, PieceList)> {
        let lead = self.lead.end - self.lead.start;
        if self.written < lead {
            let from = self.lead.start + self.written;
            let to = self.lead.end;
            return Err(Error::SpliceUnfinished { from, to });
        }
        if let Some(Range { start, end }) = self.wants() {
            return Err(Error::SpliceUnfinished {
                from: start,
                to: end,
            });
        }
        if let Some(rest) = self.rest() {
            for entry in &self.old.entries()[rest..] {
                self.list.push(entry.hash(), entry.len())?;
            }
            return Ok((Vec::new(), self.list));
        }
        let open = self.cutter.finish();
        self.take(&open)?;
        Ok((open, self.list))
    }

    /// The old piece from which every old piece stays: the open piece starts where
    /// it started and holds old bytes only, so the cut goes on as it did then.
    fn rest(&self) -> Option<usize> {
        let held = self.cutter.held() as u64;
        if held > self.next - self.resume {
            return None;
        }
        match self.old.locate(self.next - held)? {
            (piece, 0) => Some(piece),
            _ => None,
        }
    }

    fn push(&mut self, bytes: &[u8]) -> Result<Vec<Piece>> {
        let closed = self.cutter.push(bytes);
        self.take(&closed)?;
        Ok(closed)
    }

    fn take(&mut self, pieces: &[Piece]) -> Result<()> {
        for piece in pieces {
            self.list.push(piece.hash(), piece.len())?;
        }
        Ok(())
    }
}
