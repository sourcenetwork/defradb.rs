//! The streaming writer: bytes in any slicing, finished pieces to a sink.

use std::collections::VecDeque;

use blake3::Hasher;

use crate::cutter::{CutSpec, PieceCutter, PieceSizes};
use crate::error::{Error, Result};
use crate::hash::ListRoot;
use crate::list::{PieceList, PieceListBuilder};
use crate::piece::Piece;
use crate::value_id::ValueId;

/// Where a finished piece goes as soon as the cut closes it.
pub trait PieceSink {
    /// Stores `piece`, which the writer hands over exactly once.
    fn put(&mut self, piece: &Piece) -> Result<()>;
}

impl PieceSink for Vec<Piece> {
    fn put(&mut self, piece: &Piece) -> Result<()> {
        self.push(piece.clone());
        Ok(())
    }
}

impl PieceSink for VecDeque<Piece> {
    fn put(&mut self, piece: &Piece) -> Result<()> {
        self.push_back(piece.clone());
        Ok(())
    }
}

/// Cuts a value as its bytes arrive and hands every finished piece to a sink.
pub struct PieceWriter<S> {
    cutter: PieceCutter,
    list: PieceListBuilder,
    /// Every byte fed, in order, whatever the cut did with it.
    hasher: Hasher,
    fed: u64,
    sink: S,
    size: u64,
    failed: Option<Error>,
}

impl<S> PieceWriter<S>
where
    S: PieceSink,
{
    /// A writer cutting to `spec` and recording it, so the value is cut again the same way.
    pub fn new(spec: CutSpec, sink: S) -> Result<Self> {
        let cutter = PieceCutter::for_spec(&spec)?;
        Ok(Self {
            cutter,
            list: PieceListBuilder::with_spec(spec),
            hasher: Hasher::new(),
            fed: 0,
            sink,
            size: 0,
            failed: None,
        })
    }

    /// A writer cutting FastCDC version 1 between `sizes`, recording that cut.
    pub fn with_sizes(sizes: PieceSizes, sink: S) -> Result<Self> {
        Self::new(CutSpec::fastcdc_v1(sizes), sink)
    }

    /// The sink, so a caller can take the pieces it kept so far.
    pub fn sink_mut(&mut self) -> &mut S {
        &mut self.sink
    }

    /// How many bytes were fed so far, whether or not a piece holds them yet.
    pub fn fed(&self) -> u64 {
        self.fed
    }

    /// Adds `bytes` to the value's stream, handing over every piece they
    /// complete before it returns, however `bytes` is sliced.
    pub fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        self.hasher.update(bytes);
        self.fed += bytes.len() as u64;
        // handed over a piece at a time, so one write of a whole value holds
        // no more than the pieces one chunk closes
        let step = self.cutter.sizes().max() as usize;
        for chunk in bytes.chunks(step) {
            let pieces = self.cutter.push(chunk);
            self.settle(pieces)?;
        }
        Ok(())
    }

    /// Ends the stream, hands the pieces still open to the sink, and returns the
    /// value's id, its list's root, and its list.
    pub fn finish(self) -> Result<(ValueId, ListRoot, PieceList)> {
        let (id, root, list, _sink) = self.finish_with_sink()?;
        Ok((id, root, list))
    }

    /// Ends the stream like [`finish`](Self::finish) and hands the sink back too,
    /// so a sink that kept the pieces (`Vec<Piece>`) gives them to the caller.
    pub fn finish_with_sink(mut self) -> Result<(ValueId, ListRoot, PieceList, S)> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let pieces = self.cutter.finish();
        self.settle(pieces)?;
        let list = self.list.build();
        let id = ValueId::new(self.hasher.finalize(), self.fed);
        Ok((id, list.root(), list, self.sink))
    }

    /// The id of the bytes fed so far, which is the value's id once `finish`
    /// has taken the rest.
    pub fn value_id(&self) -> ValueId {
        ValueId::new(self.hasher.finalize(), self.fed)
    }

    /// The cut this writer cuts to, which the list it builds records.
    pub fn spec(&self) -> &CutSpec {
        self.cutter.spec()
    }

    /// How many bytes of the value have reached the sink as pieces so far.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// How many of the value's pieces have reached the sink so far.
    pub fn pieces(&self) -> usize {
        self.list.len()
    }

    /// The error the sink stopped the writer on, if it did.
    pub fn failure(&self) -> Option<&Error> {
        self.failed.as_ref()
    }

    /// Hands `pieces` to the sink in order, keeping the list's entries only for
    /// the ones the sink took.
    fn settle(&mut self, pieces: Vec<Piece>) -> Result<()> {
        for piece in pieces {
            match self.sink.put(&piece) {
                Ok(()) => {
                    self.list.push(&piece)?;
                    self.size += u64::from(piece.len());
                }
                Err(error) => {
                    self.failed = Some(error.clone());
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}

impl<S> std::fmt::Debug for PieceWriter<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PieceWriter({} pieces, {} bytes, {} held)",
            self.list.len(),
            self.size,
            self.cutter.held()
        )
    }
}
