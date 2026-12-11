//! Writing frames: whole sections in, one compressed frame at a time out.

use std::io::Error as IoError;

use zstd::zstd_safe;

use crate::error::{Error, Result};
use crate::frames::seek_table::{SeekTable, SeekTableEntry};

/// The zstd compressor frames are written with, and the frames it has closed.
#[derive(Debug)]
pub struct FrameWriter {
    encoder: FrameEncoder,
    target: usize,
    buf: Vec<u8>,
    entries: Vec<SeekTableEntry>,
    /// Frames closed so far, which outlives the entries `finish` moves into the
    /// table.
    closed: usize,
    /// The refusal that stopped the writer, kept as its own message. zstd's
    /// encoder is in an unknown state after a compression failure, and a frame
    /// the seek table cannot name has no name to give: either way the writer
    /// refuses to go on rather than write a stream that does not hold what it
    /// accepted.
    failed: Option<String>,
    /// Set by a test to make one frame's compression fail the way a heap failure
    /// inside zstd does, which no reachable input makes zstd do.
    #[cfg(test)]
    fail_compression_at: Option<usize>,
    finished: bool,
}

impl FrameWriter {
    /// A writer aiming its frames at `target` uncompressed bytes.
    pub fn new(target: usize, level: i32) -> Result<Self> {
        Ok(Self {
            encoder: FrameEncoder::new(level)?,
            target: target.max(1),
            buf: Vec::new(),
            entries: Vec::new(),
            closed: 0,
            failed: None,
            #[cfg(test)]
            fail_compression_at: None,
            finished: false,
        })
    }

    /// The CAR bytes held but not yet framed.
    ///
    /// It never grows past the target plus the largest section handed over.
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// The frames closed so far, which `finish` does not reset.
    pub fn frames(&self) -> usize {
        self.closed
    }

    /// Hands over one whole section, returning the chunks of finished frames.
    ///
    /// A failure stops the writer for good: every later call answers it, and
    /// `finish` writes nothing more. No output the writer does produce can
    /// therefore leave out a section it already accepted, and a section refused
    /// here is never written twice.
    pub fn section(&mut self, section: &[u8]) -> Result<Vec<Vec<u8>>> {
        if let Some(error) = &self.failed {
            return Err(Error::WriterFailed(error.clone()));
        }
        if self.finished {
            return Err(Error::WriterFinished);
        }
        if !self.buf.is_empty() && section.len() >= self.target {
            // A section that fills a frame on its own is that frame, never
            // mixed into the one before it. A failure in either frame stops the
            // writer for good, so no later call can complete the archive the
            // chunk this call dropped belonged to.
            let mut chunks = self.flush()?;
            self.buf.extend_from_slice(section);
            chunks.append(&mut self.flush()?);
            return Ok(chunks);
        }
        self.buf.extend_from_slice(section);
        if self.buf.len() >= self.target {
            return self.flush();
        }
        Ok(Vec::new())
    }

    /// Closes the last frame and appends the seek table.
    ///
    /// The table is encoded before its entries are moved out, and a failure here
    /// is kept: a writer whose frames cannot be named never reports a later call
    /// as a finished archive, so a retry cannot write a file that leaves out a
    /// frame the caller already received.
    pub fn finish(&mut self) -> Result<(Vec<Vec<u8>>, SeekTable)> {
        if let Some(error) = &self.failed {
            return Err(Error::WriterFailed(error.clone()));
        }
        if self.finished {
            return Err(Error::WriterFinished);
        }
        let mut chunks = self.flush()?;
        // The bytes are made before the entries move out, and a failure keeps the
        // writer refused: a retry after a failed encode would otherwise report a
        // finished archive with an empty table.
        let encoded = match SeekTable::encode_entries(&self.entries) {
            Ok(encoded) => encoded,
            Err(error) => return Err(self.refuse(error)),
        };
        let table = SeekTable::new(std::mem::take(&mut self.entries));
        chunks.push(encoded);
        self.finished = true;
        Ok((chunks, table))
    }

    /// Makes the frame at `index` fail to compress the way a heap failure inside
    /// zstd does, which no reachable input makes zstd do.
    #[cfg(test)]
    pub(crate) fn fail_compression_at(&mut self, index: usize) {
        self.fail_compression_at = Some(index);
    }

    /// Compresses every buffered section as one frame.
    ///
    /// The bytes are compressed before the buffer is emptied, so a failure
    /// leaves the sections it holds where they were instead of dropping them.
    fn flush(&mut self) -> Result<Vec<Vec<u8>>> {
        if self.buf.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(error) = &self.failed {
            return Err(Error::WriterFailed(error.clone()));
        }
        let index = self.closed;
        let buf = std::mem::take(&mut self.buf);
        let compressed = match self.compress(index, &buf) {
            Ok(compressed) => compressed,
            Err(error) => {
                self.buf = buf;
                return Err(error);
            }
        };
        let entry = match Self::entry(buf.len(), compressed.len()) {
            Ok(entry) => entry,
            Err(error) => {
                self.buf = buf;
                return Err(error);
            }
        };
        // The table's payload is a `u32` long, so a frame whose entry would not
        // fit it can never be named. That is weighed before the entry is kept, so
        // no frame is closed without a name, and the refusal is the writer's last
        // word: no retry finishes into an archive with the frame left out.
        if let Err(error) = self.check_table_room(1) {
            self.buf = buf;
            return Err(error);
        }
        self.commit(entry);
        // The sections this frame holds are in it now, so the buffer is free; its
        // room is kept for the next frame.
        let mut buf = buf;
        buf.clear();
        self.buf = buf;
        Ok(vec![compressed])
    }

    /// One frame's bytes compressed, without committing or clearing anything.
    ///
    /// A failure is the writer's last word: zstd's encoder is in an unknown state
    /// after it, so nothing more can be trusted to compress.
    fn compress(&mut self, index: usize, frame: &[u8]) -> Result<Vec<u8>> {
        #[cfg(test)]
        let compression = if self.fail_compression_at == Some(index) {
            self.fail_compression_at = None;
            Err(Error::Compression(IoError::other("induced")))
        } else {
            self.encoder.encode(frame, index)
        };
        #[cfg(not(test))]
        let compression = self.encoder.encode(frame, index);
        compression.map_err(|error| self.refuse(error))
    }

    /// One frame's sizes, as the seek table records them.
    fn entry(uncompressed: usize, compressed: usize) -> Result<SeekTableEntry> {
        Ok(SeekTableEntry {
            compressed: u32::try_from(compressed)
                .map_err(|_| Error::SeekTable("frame is too large".to_string()))?,
            uncompressed: u32::try_from(uncompressed)
                .map_err(|_| Error::SeekTable("frame is too large".to_string()))?,
        })
    }

    /// Refuses the next `count` frames before any of them is committed, when the
    /// table they would extend cannot name them.
    ///
    /// The table's payload is a `u32` long, so a frame whose entry does not fit
    /// in it can never be described: the writer is stopped for good rather than
    /// finishing an archive that leaves out a frame the caller already received.
    fn check_table_room(&mut self, count: usize) -> Result<()> {
        // The whole encoded table, not just its payload: `finish` allocates it,
        // and a size this target cannot allocate is a table with no frame to
        // name.
        match SeekTable::encoded_len(self.entries.len().saturating_add(count)) {
            Ok(_) => Ok(()),
            Err(error) => Err(self.refuse(error)),
        }
    }

    /// Adds one finished frame's entry to the table and counts the frame.
    fn commit(&mut self, entry: SeekTableEntry) {
        self.entries.push(entry);
        self.closed += 1;
    }

    /// Keeps `error` as the writer's last word, and answers it.
    fn refuse(&mut self, error: Error) -> Error {
        self.failed = Some(error.unlatched());
        error
    }
}

/// The zstd compressor frames are written with: one frame, its checksum on and
/// its uncompressed size in the header so a reader can size its buffer.
struct FrameEncoder {
    compressor: zstd::bulk::Compressor<'static>,
}

impl std::fmt::Debug for FrameEncoder {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("FrameEncoder")
    }
}

impl FrameEncoder {
    fn new(level: i32) -> Result<Self> {
        let mut compressor = zstd::bulk::Compressor::new(level).map_err(compress_error)?;
        compressor
            .set_parameter(zstd_safe::CParameter::ChecksumFlag(true))
            .map_err(compress_error)?;
        compressor
            .set_parameter(zstd_safe::CParameter::ContentSizeFlag(true))
            .map_err(compress_error)?;
        Ok(Self { compressor })
    }

    fn encode(&mut self, frame: &[u8], index: usize) -> Result<Vec<u8>> {
        self.compressor
            .compress(frame)
            .map_err(|error| Error::Compression(IoError::other(format!("frame {index}: {error}"))))
    }
}

fn compress_error(error: IoError) -> Error {
    Error::Compression(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_flush_keeps_the_sections_it_holds() {
        // A frame writer whose next flush fails the way a heap failure inside
        // zstd does: the sections already buffered stay buffered and stay out of
        // the seek table, and the writer refuses to finish, so nothing it returns
        // can leave an accepted section out of the stream.
        let mut writer = FrameWriter::new(4, 3).expect("frame writer");
        let accepted = writer.section(b"ab").expect("a section under the target");
        assert!(accepted.is_empty(), "nothing is flushed by two bytes");
        assert_eq!(writer.buffered(), 2);
        let frames = writer.frames();

        writer.fail_compression_at(0);
        assert!(writer.section(b"cd").is_err(), "the flush fails");
        assert_eq!(writer.buffered(), 4, "the buffered sections are kept");
        assert_eq!(writer.frames(), frames, "no frame was counted");
        assert!(writer.finish().is_err(), "a failed writer cannot finish");
        // Every later call answers the same way, and says the writer refused.
        let again = writer.section(b"ef").unwrap_err().to_string();
        assert!(
            matches!(writer.finish(), Err(Error::WriterFailed(_))),
            "the refusal is kept"
        );
        assert_eq!(
            again.matches("refused").count(),
            1,
            "the refusal is wrapped twice: {again}"
        );
    }

    #[test]
    fn a_failed_finish_keeps_its_frames_and_never_reports_success() {
        // `finish` closes the last frame before it makes the table: a failure in
        // that frame must not leave the writer able to finish on a later call with
        // the frame's entry already moved into a table nobody kept.
        let mut writer = FrameWriter::new(1 << 20, 3).expect("frame writer");
        writer.section(b"ab").expect("a buffered section");
        writer.fail_compression_at(0);
        assert!(writer.finish().is_err(), "the frame cannot be closed");
        assert_eq!(writer.frames(), 0, "no frame was counted");
        assert_eq!(writer.buffered(), 2, "the section is still held");
        assert!(
            matches!(writer.finish(), Err(Error::WriterFailed(_))),
            "a failed finish is never retried into a success"
        );
        assert_eq!(writer.frames(), 0);
    }

    #[test]
    fn a_failure_finishing_the_second_of_two_frames_never_finishes_the_archive() {
        // A section that fills a frame on its own follows one that is still
        // buffered, so two frames are finished in one call. The second cannot
        // compress: the chunks are dropped with the refusal, and the writer can
        // never be finished, so no archive leaves out the frame that failed.
        let mut writer = FrameWriter::new(4, 3).expect("frame writer");
        let accepted = writer.section(b"ab").expect("a section under the target");
        assert!(accepted.is_empty());

        writer.fail_compression_at(1);
        assert!(writer.section(b"cdefgh").is_err(), "the second flush fails");
        assert!(matches!(writer.finish(), Err(Error::WriterFailed(_))));
        assert!(
            matches!(writer.section(b"ij"), Err(Error::WriterFailed(_))),
            "the refusal is kept"
        );
    }
}
