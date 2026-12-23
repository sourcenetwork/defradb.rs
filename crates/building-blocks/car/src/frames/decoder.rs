//! Reading frames: compressed bytes in, one whole frame at a time out.

use zstd::stream::raw::{Decoder, Operation};
use zstd::zstd_safe;

use crate::error::{Error, Result};
use crate::frames::seek_table::{
    EntryFingerprint, SeekTable, SeekTableEntry, SKIPPABLE_HEADER_LEN, SKIPPABLE_MAGIC,
};

/// A zstd frame's magic, the four bytes every compressed frame starts with.
pub const ZSTD_MAGIC: u32 = 0xFD2F_B528;
/// The most bytes one step of the decoder writes into a frame's output.
const CHUNK: usize = 64 << 10;

/// zstd's own maximum for a frame's window log: 31 on a 64-bit target, 30 on a
/// 32-bit one (`ZSTD_WINDOWLOG_MAX_64` and `ZSTD_WINDOWLOG_MAX_32`).
const WINDOW_LOG_MAX: u32 = if usize::BITS >= 64 { 31 } else { 30 };

/// The most bytes one frame may take on the wire.
///
/// A frame decompresses to at most `max_frame` bytes, and zstd's own bound for
/// that many bytes is the most any encoder's compressed form of it takes, the
/// zstd frame header included.
fn frame_wire_bound(max_frame: usize) -> usize {
    zstd_safe::compress_bound(max_frame).max(1)
}

/// Decompresses a file's frames one at a time as its bytes arrive.
///
/// Every yielded item is one whole frame's uncompressed bytes and its sizes, so
/// a caller sees exactly what the seek table records. A frame's bytes are held
/// until the frame ends, so at most one frame is buffered, and [`FrameReader::feed`]
/// refuses more compressed input than that bound holds.
#[derive(Debug)]
pub struct FrameReader {
    decoder: FrameDecoder,
    input: Vec<u8>,
    read: usize,
    fingerprint: EntryFingerprint,
    max_frame: usize,
    max_input: usize,
    started: bool,
    saw_frame: bool,
    /// Whitespace was skipped before the file's first non-whitespace byte.
    leading_whitespace: bool,
    at_seek_table: bool,
    table_taken: bool,
    /// The refusal that stopped the file, kept as its own message so every
    /// later call answers it once over, and nothing is read or accepted past it.
    failed: Option<String>,
    ended: bool,
}

impl FrameReader {
    /// A reader refusing a frame that decompresses to more than `max_frame`.
    pub fn new(max_frame: usize) -> Result<Self> {
        // A bound of zero still decodes frames of at most one byte, and the
        // decoder and the wire bound agree on it.
        let max_frame = max_frame.max(1);
        let max_input = frame_wire_bound(max_frame);
        Ok(Self {
            decoder: FrameDecoder::new(max_frame, max_input)?,
            input: Vec::new(),
            read: 0,
            fingerprint: EntryFingerprint::new(),
            max_frame,
            max_input,
            started: false,
            saw_frame: false,
            leading_whitespace: false,
            at_seek_table: false,
            table_taken: false,
            failed: None,
            ended: false,
        })
    }

    /// Adds bytes to the file read so far.
    ///
    /// The buffer is compacted once here, not on every decode step.
    ///
    /// A chunk that would leave more compressed input held than the reader's
    /// bound is refused with [`Error::InputBackpressure`], and a refused chunk
    /// is not buffered. The bound is one frame's compressed bytes plus the seek
    /// table's, so the caller's discipline is to feed at most
    /// [`FrameReader::input_room`] bytes, take the frames they yield, then feed
    /// the next slice.
    ///
    /// Once [`FrameReader::end`] is called, no bytes are taken: the stream's
    /// length was declared, and a chunk after it is the caller's mistake
    /// ([`Error::FeedAfterEnd`]). Once the reader has refused the file, no bytes
    /// are taken either ([`Error::AfterFailure`]): its refusal is the stream's
    /// last word.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<()> {
        if let Some(error) = &self.failed {
            return Err(Error::AfterFailure(error.clone()));
        }
        if self.ended {
            return Err(Error::FeedAfterEnd);
        }
        if self.table_taken && !bytes.is_empty() {
            // The table was the file's last item, so a byte after it is a
            // refusal of the file, not of this chunk: it is kept like any other.
            return Err(self.refuse(Error::SeekTableMismatch));
        }
        let held = self.pending().len().saturating_add(bytes.len());
        let max = self.input_bound();
        if held > max {
            return Err(Error::InputBackpressure { held, max });
        }
        if self.read > 0 {
            self.input.drain(..self.read);
            self.read = 0;
        }
        self.input.extend_from_slice(bytes);
        Ok(())
    }

    /// The most compressed input the reader holds before its events are drained.
    ///
    /// A chunk holding one whole frame, and the seek table for the frames read
    /// so far after it, always makes progress, so the bound is that frame's
    /// bytes plus the table's. The table is held whole before it decodes and can
    /// be larger than a frame when frames are small; one more entry leaves room
    /// for the frame the table's own arrival completes.
    fn input_bound(&self) -> usize {
        let table = SeekTable::payload_len((self.fingerprint.count() as usize).saturating_add(1))
            .map_or(0, |payload| {
                SKIPPABLE_HEADER_LEN.saturating_add(payload as usize)
            });
        self.max_input.saturating_add(table)
    }

    /// How many bytes [`FrameReader::feed`] takes right now.
    ///
    /// A caller reads at most this many bytes, feeds them, takes the frames they
    /// yield, and asks again. A whole frame is never more bytes than the bound,
    /// so draining always leaves room. Zero room with input still unread means
    /// the frame being read is compressed to more than the bound, which no frame
    /// this codec writes is: the file is refused, and a caller that keeps
    /// feeding gets [`Error::InputBackpressure`].
    ///
    /// Zero room does not say the input ended: only [`FrameReader::end`], or a
    /// reader that already refused the file, offers none. A caller must stop on
    /// its own source's end and then call [`FrameReader::end`], so bytes after
    /// the seek table reach [`FrameReader::feed`] and are refused there rather
    /// than silently left unread.
    pub fn input_room(&self) -> usize {
        if self.ended || self.failed.is_some() {
            return 0;
        }
        self.input_bound().saturating_sub(self.pending().len())
    }

    /// Signals that no more bytes will arrive.
    pub fn end(&mut self) {
        self.ended = true;
    }

    /// True once the seek table is next, which is where the frames stop.
    pub fn at_seek_table(&self) -> bool {
        self.at_seek_table
    }

    /// True once the seek table has been taken off the stream.
    pub fn table_taken(&self) -> bool {
        self.table_taken
    }

    /// The bytes buffered but not yet consumed.
    pub fn pending(&self) -> &[u8] {
        &self.input[self.read..]
    }

    /// The room the input buffer keeps, consumed bytes included.
    pub fn input_capacity(&self) -> usize {
        self.input.capacity()
    }

    /// The sizes of the frames read so far, as a count and a digest.
    pub fn seen(&self) -> &EntryFingerprint {
        &self.fingerprint
    }

    /// True once a zstd frame's first bytes were read, so the file is a zstd
    /// stream even if it stops inside that frame.
    pub fn started(&self) -> bool {
        self.started
    }

    /// The bytes the frame being decompressed holds, and the room it keeps for
    /// more.
    pub fn decoding(&self) -> usize {
        self.decoder.out.capacity()
    }

    /// True when a frame is half decompressed, so the file stopped inside it.
    pub fn is_inside_frame(&self) -> bool {
        !self.decoder.is_idle()
    }

    /// The next whole frame: its uncompressed bytes and its sizes.
    ///
    /// A frame the reader rejects is the stream's last word: the error is kept
    /// and every later call answers it, so a rejected frame is not read past and
    /// cannot turn into a clean end. A call that only needs more input answers
    /// `None` and stays retryable.
    pub fn next_frame(&mut self) -> Result<Option<(Vec<u8>, SeekTableEntry)>> {
        if let Some(error) = &self.failed {
            return Err(Error::AfterFailure(error.clone()));
        }
        self.read_frame().map_err(|error| self.refuse(error))
    }

    /// Keeps `error` as the stream's last word, and answers it.
    fn refuse(&mut self, error: Error) -> Error {
        self.failed = Some(error.unlatched());
        error
    }

    fn read_frame(&mut self) -> Result<Option<(Vec<u8>, SeekTableEntry)>> {
        loop {
            if self.table_taken && !self.pending().is_empty() {
                return Err(Error::SeekTableMismatch);
            }
            if self.at_seek_table || self.pending().is_empty() {
                return Ok(None);
            }
            if self.decoder.is_idle() {
                if !self.saw_frame {
                    let skip = self
                        .pending()
                        .iter()
                        .take_while(|byte| matches!(**byte, b' ' | b'\t' | b'\n' | b'\r'))
                        .count();
                    if skip > 0 {
                        self.read += skip;
                        self.leading_whitespace = true;
                        if self.pending().is_empty() {
                            return Ok(None);
                        }
                    }
                    if self.leading_whitespace {
                        if matches!(self.pending()[0], b'{' | b'[') {
                            return Err(Error::JsonBackup);
                        }
                        // Whitespace precedes neither a backup frame nor JSON.
                        return Err(Error::NotABackup);
                    }
                    if self
                        .pending()
                        .first()
                        .is_some_and(|byte| matches!(byte, b'{' | b'['))
                    {
                        return Err(Error::JsonBackup);
                    }
                }
                let pending = self.pending();
                if pending.len() < 4 {
                    return Ok(None);
                }
                let magic = u32::from_le_bytes([pending[0], pending[1], pending[2], pending[3]]);
                if magic == SKIPPABLE_MAGIC {
                    self.at_seek_table = true;
                    return Ok(None);
                }
                if !self.saw_frame && magic != ZSTD_MAGIC {
                    // Neither a zstd frame nor a seek table: not a backup.
                    return Err(Error::NotABackup);
                }
                if magic != ZSTD_MAGIC {
                    return Err(Error::CorruptFrame(self.decoder.index));
                }
                // A zstd frame's first four bytes are enough to know the file
                // is a zstd stream, which a cut inside its header still is.
                let head = frame_head(pending, self.decoder.index)?;
                self.started = true;
                let Some(head) = head else {
                    return Ok(None);
                };
                if !head.checksum {
                    // Every frame a backup writes has one, so a zstd file whose
                    // first frame lacks it is some other file.
                    if !self.saw_frame {
                        return Err(Error::NotABackup);
                    }
                    return Err(Error::FrameChecksumMissing(self.decoder.index));
                }
                if head.window > self.max_frame as u64
                    || head
                        .content
                        .is_some_and(|size| size > self.max_frame as u64)
                {
                    return Err(Error::FrameTooLarge(self.decoder.index));
                }
            }
            let (input, read) = (&self.input[self.read..], self.read);
            let step = self.decoder.step(input)?;
            self.read += step.consumed;
            debug_assert_eq!(self.read, read + step.consumed);
            if step.done {
                let index = self.decoder.index;
                let (frame, entry) = self.decoder.take_frame()?;
                if frame.is_empty() {
                    // Before the header, a frame holding nothing is a zstd file
                    // of no content (`zstd < /dev/null`), which is no backup;
                    // after it, a backup's own frame is never empty.
                    if !self.saw_frame {
                        return Err(Error::NotABackup);
                    }
                    return Err(Error::EmptyFrame(index));
                }
                self.fingerprint.push(entry)?;
                self.saw_frame = true;
                return Ok(Some((frame, entry)));
            }
            if step.consumed == 0 && step.written == 0 {
                return Ok(None);
            }
        }
    }

    /// Takes the seek table off the front of the buffered bytes.
    ///
    /// The table's length is known before its bytes are: a header naming any
    /// other length is refused as soon as its eight bytes arrive, so a file
    /// cannot make the reader wait for gigabytes of table.
    pub fn take_seek_table(&mut self) -> Result<Option<SeekTable>> {
        if let Some(error) = &self.failed {
            return Err(Error::AfterFailure(error.clone()));
        }
        self.read_seek_table().map_err(|error| self.refuse(error))
    }

    fn read_seek_table(&mut self) -> Result<Option<SeekTable>> {
        if self.table_taken {
            return Ok(None);
        }
        if !self.at_seek_table {
            return Ok(None);
        }
        let pending = self.pending();
        if pending.len() < SKIPPABLE_HEADER_LEN {
            return Ok(None);
        }
        let expected = SeekTable::payload_len(self.fingerprint.count() as usize)?;
        let declared = u32::from_le_bytes([pending[4], pending[5], pending[6], pending[7]]);
        if declared != expected {
            return Err(Error::SeekTable("payload length mismatch".to_string()));
        }
        let total = SKIPPABLE_HEADER_LEN
            .checked_add(expected as usize)
            .ok_or_else(|| Error::SeekTable("payload length mismatch".to_string()))?;
        if pending.len() < total {
            return Ok(None);
        }
        let table = SeekTable::decode(&pending[..total])?;
        self.read += total;
        self.table_taken = true;
        Ok(Some(table))
    }
}

/// What a zstd frame's header says about its size, read before decompressing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FrameHead {
    /// The most window the frame may name, which bounds the decoder's buffers.
    window: u64,
    /// The frame's uncompressed size when its header names one.
    content: Option<u64>,
    /// Whether the frame carries a content checksum.
    checksum: bool,
}

/// Reads a zstd frame's header: its window, its content size and whether it
/// carries a checksum.
///
/// `Ok(None)` means the header's bytes have not all arrived.
fn frame_head(bytes: &[u8], index: usize) -> Result<Option<FrameHead>> {
    let Some(&descriptor) = bytes.get(4) else {
        return Ok(None);
    };
    if descriptor & 0x08 != 0 {
        // The reserved bit no zstd frame sets.
        return Err(Error::CorruptFrame(index));
    }
    let single = descriptor & 0x20 != 0;
    let checksum = descriptor & 0x04 != 0;
    let dict_len = [0, 1, 2, 4][(descriptor & 0x03) as usize];
    let size_flag = descriptor >> 6;
    // A single-segment frame always names its content size, in one byte even
    // for the smallest flag.
    let sizes = if single { [1, 2, 4, 8] } else { [0, 2, 4, 8] };
    let size_len = sizes[size_flag as usize];
    let mut at = 5;
    let window = if single {
        None
    } else {
        let Some(&byte) = bytes.get(at) else {
            return Ok(None);
        };
        at += 1;
        let log = 10 + u64::from(byte >> 3);
        let base = 1u64 << log;
        Some(base + base / 8 * u64::from(byte & 0x07))
    };
    at += dict_len;
    if bytes.len() < at + size_len {
        return Ok(None);
    }
    let content = match size_len {
        0 => None,
        1 => Some(u64::from(bytes[at])),
        // A two-byte size is written 256 below its value.
        2 => Some(u64::from(u16::from_le_bytes([bytes[at], bytes[at + 1]])) + 256),
        4 => Some(u64::from(u32::from_le_bytes(
            bytes[at..at + 4].try_into().expect("four bytes"),
        ))),
        _ => Some(u64::from_le_bytes(
            bytes[at..at + 8].try_into().expect("eight bytes"),
        )),
    };
    Ok(Some(FrameHead {
        window: window.or(content).unwrap_or(u64::MAX),
        content,
        checksum,
    }))
}

/// The outcome of one feed to the frame decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DecodeStep {
    /// The bytes of the input this step took.
    consumed: usize,
    /// The bytes this step added to the frame, not the frame's size so far.
    written: usize,
    /// Whether the frame ended at this step.
    done: bool,
}

/// One zstd frame's decompression, restarted for every frame.
struct FrameDecoder {
    decoder: Decoder<'static>,
    index: usize,
    out: Vec<u8>,
    consumed: usize,
    max: usize,
    max_input: usize,
}

impl std::fmt::Debug for FrameDecoder {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FrameDecoder")
            .field("index", &self.index)
            .field("held", &self.out.len())
            .field("consumed", &self.consumed)
            .finish()
    }
}

impl FrameDecoder {
    fn new(max: usize, max_input: usize) -> Result<Self> {
        let max = max.max(1);
        let mut decoder = Decoder::new().map_err(|_| Error::CorruptFrame(0))?;
        // Without this zstd honors a frame's own window, up to 128 MiB, before
        // any output is checked against the bound. zstd refuses a window log
        // over its own maximum, so the bound's log is clamped to it.
        let log = usize::BITS - (max - 1).leading_zeros();
        decoder
            .set_parameter(zstd_safe::DParameter::WindowLogMax(
                log.clamp(10, WINDOW_LOG_MAX),
            ))
            .map_err(|_| Error::CorruptFrame(0))?;
        Ok(Self {
            decoder,
            index: 0,
            out: Vec::new(),
            consumed: 0,
            max,
            max_input,
        })
    }

    /// True when no bytes of a frame have been taken.
    fn is_idle(&self) -> bool {
        self.consumed == 0 && self.out.is_empty()
    }

    /// Feeds the start of a frame from `input`, growing the frame's output by at
    /// most `CHUNK` bytes and never past `max + 1`.
    fn step(&mut self, input: &[u8]) -> Result<DecodeStep> {
        // A frame may hold `max` bytes; the one byte past it is how a frame
        // over the bound is seen rather than silently cut.
        let limit = self.max.saturating_add(1);
        let want = (limit - self.out.len()).min(CHUNK);
        // Only a step that does not fit in the room already reserved grows the
        // buffer, and then geometrically, capped at the frame's limit: a large
        // frame costs a handful of copies instead of one every `CHUNK` bytes,
        // and a small step costs none.
        if self.out.capacity() < self.out.len() + want {
            let target = (self.out.len() + want)
                .max(self.out.capacity().saturating_mul(2))
                .min(limit);
            self.out.reserve_exact(target - self.out.len());
        }
        let filled = self.out.len();
        let mut in_buffer = zstd_safe::InBuffer::around(input);
        let (hint, written) = {
            let mut out = zstd_safe::OutBuffer::around_pos(&mut self.out, filled);
            let hint = self
                .decoder
                .run(&mut in_buffer, &mut out)
                .map_err(|_| Error::CorruptFrame(self.index))?;
            (hint, out.pos())
        };
        let consumed = in_buffer.pos();
        // No frame this codec writes takes more bytes on the wire than the
        // bound, so a frame that does is refused however it was fed.
        let taken = self
            .consumed
            .checked_add(consumed)
            .filter(|taken| *taken <= self.max_input)
            .ok_or(Error::FrameOverWire(self.index))?;
        self.out.truncate(written);
        if written > self.max {
            return Err(Error::FrameTooLarge(self.index));
        }
        self.consumed = taken;
        // The bytes this step wrote: `out.pos()` is the whole frame's position.
        let written = written - filled;
        if hint == 0 {
            return Ok(DecodeStep {
                consumed,
                written,
                done: true,
            });
        }
        Ok(DecodeStep {
            consumed,
            written,
            done: false,
        })
    }

    /// The frame that just ended: its bytes and its sizes. The decoder is reset,
    /// so the next frame starts at the stream's next byte.
    fn take_frame(&mut self) -> Result<(Vec<u8>, SeekTableEntry)> {
        self.decoder
            .reinit()
            .map_err(|_| Error::CorruptFrame(self.index))?;
        let bytes = std::mem::take(&mut self.out);
        let entry = SeekTableEntry {
            compressed: u32::try_from(self.consumed)
                .map_err(|_| Error::SeekTable(format!("frame {} is too large", self.index)))?,
            uncompressed: u32::try_from(bytes.len())
                .map_err(|_| Error::SeekTable(format!("frame {} is too large", self.index)))?,
        };
        self.index += 1;
        self.consumed = 0;
        Ok((bytes, entry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zstd frame with its content checksum on, the shape a backup writes.
    fn frame(bytes: &[u8]) -> Vec<u8> {
        let mut compressor = zstd::bulk::Compressor::new(3).expect("compressor");
        compressor
            .set_parameter(zstd_safe::CParameter::ChecksumFlag(true))
            .expect("checksum flag");
        compressor.compress(bytes).expect("compress")
    }

    #[test]
    fn a_json_file_is_refused_as_a_json_backup() {
        for bytes in [
            br#"{"name":"Book"}"#.as_slice(),
            b"  \n\t[{\"name\":\"Book\"}]".as_slice(),
        ] {
            let mut reader = FrameReader::new(1 << 10).expect("frame reader");
            reader.feed(bytes).expect("feed");
            assert!(
                matches!(reader.next_frame(), Err(Error::JsonBackup)),
                "expected a JSON backup refusal"
            );
            assert!(matches!(
                reader.next_frame(),
                Err(Error::AfterFailure(message)) if message.contains("defradb-convert")
            ));
        }

        // Leading whitespace may arrive in its own chunks before the JSON does.
        let mut reader = FrameReader::new(1 << 10).expect("frame reader");
        reader.feed(b"  ").expect("feed");
        assert!(matches!(reader.next_frame(), Ok(None)));
        reader.feed(b"\t").expect("feed");
        assert!(matches!(reader.next_frame(), Ok(None)));
        reader.feed(b"\n{\"a\":1}").expect("feed");
        assert!(matches!(reader.next_frame(), Err(Error::JsonBackup)));

        // Whitespace followed by anything else is not a backup: it is no
        // backup's first byte, and no JSON's either.
        let mut reader = FrameReader::new(1 << 10).expect("frame reader");
        reader.feed(b"  abc").expect("feed");
        assert!(matches!(reader.next_frame(), Err(Error::NotABackup)));
        let mut reader = FrameReader::new(1 << 10).expect("frame reader");
        reader.feed(b"  ").expect("feed");
        assert!(matches!(reader.next_frame(), Ok(None)));
        reader.feed(b"abc").expect("feed");
        assert!(matches!(reader.next_frame(), Err(Error::NotABackup)));

        // A form feed is not JSON whitespace (RFC 8259): it starts no JSON.
        let mut reader = FrameReader::new(1 << 10).expect("frame reader");
        reader.feed(b"\x0c{\"a\":1}").expect("feed");
        assert!(matches!(reader.next_frame(), Err(Error::NotABackup)));

        // A valid frame does not start with whitespace either.
        let mut reader = FrameReader::new(1 << 10).expect("frame reader");
        let mut prefixed = b" ".to_vec();
        prefixed.extend_from_slice(&frame(b"content"));
        reader.feed(&prefixed).expect("feed");
        assert!(matches!(reader.next_frame(), Err(Error::NotABackup)));
    }

    #[test]
    fn a_rejected_frame_is_not_read_past() {
        // A crafted frame: a valid zstd header naming one byte, then a raw block
        // whose content is two bytes. zstd refuses it, and every later call
        // answers the same refusal rather than reading on.
        let mut bytes = 0xFD2F_B528u32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&[0x24, 0x01]); // single segment, checksum, size 1
        bytes.extend_from_slice(&[0x09, 0x00, 0x00, 0x02, 0x03]); // 1 byte, says 2
        bytes.extend_from_slice(&[0, 0, 0, 0]); // a checksum that cannot match
        let mut reader = FrameReader::new(1 << 10).expect("frame reader");
        reader.feed(&bytes).expect("feed");
        assert!(reader.next_frame().is_err(), "the frame is refused");
        assert!(matches!(reader.next_frame(), Err(Error::AfterFailure(_))));
    }

    #[test]
    fn a_step_that_fits_reserves_nothing_more() {
        // A frame fed in small slices whose content names its own size: the room
        // is reserved geometrically, so the capacity is raised a handful of times
        // however many steps the frame takes. A step that reserved exactly what
        // it needs would raise it once per step, and the frame's buffer would be
        // copied on every one of them.
        // Incompressible bytes, so the frame takes one step per output chunk
        // rather than a handful: the count of room raises is what is measured.
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let bytes: Vec<u8> = (0..4 << 20)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        let compressed = frame(&bytes);
        let mut decoder =
            FrameDecoder::new(bytes.len(), frame_wire_bound(bytes.len())).expect("decoder");
        // Small slices, so the decoder is input-starved and takes many steps: a
        // step's room is only the room already reserved, so the count of raises
        // is what the growth costs.
        let mut rest = compressed.as_slice();
        let mut steps = 0;
        let mut raised = 0;
        let mut room = 0;
        while !rest.is_empty() {
            let slice = &rest[..rest.len().min(512)];
            let step = decoder.step(slice).expect("step");
            rest = &rest[step.consumed..];
            if step.consumed == 0 && step.written == 0 {
                panic!("the step at {steps} moved nothing");
            }
            steps += 1;
            if decoder.out.capacity() > room {
                room = decoder.out.capacity();
                raised += 1;
            }
        }
        assert!(steps > 32, "the frame took {steps} steps");
        assert!(
            raised <= 10,
            "{raised} of {steps} steps raised the room, which is a copy a step"
        );
        // And the room stays near the frame, not twice it rounded up every step.
        assert!(
            room <= 2 * (bytes.len() + 1),
            "a {} byte frame reserved {room} bytes",
            bytes.len()
        );
    }

    #[test]
    fn a_step_reports_the_bytes_it_wrote_not_the_frames_size() {
        // One frame fed in several steps: each step's `written` is the bytes
        // that step added, so they add up to the frame's size and none reports
        // more than is left. A cumulative position would make a later step
        // report the whole frame, and the reader's zero-progress guard would
        // never fire.
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let bytes: Vec<u8> = (0..200 << 10)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        let compressed = frame(&bytes);
        let max_input = frame_wire_bound(bytes.len());
        let mut decoder = FrameDecoder::new(bytes.len(), max_input).expect("decoder");

        let mut written = 0;
        let mut rest = compressed.as_slice();
        let mut steps = 0;
        while !rest.is_empty() {
            let step = decoder.step(rest).expect("step");
            rest = &rest[step.consumed..];
            assert!(
                step.written <= bytes.len() - written,
                "step {steps} reports {} bytes with {} of {} left",
                step.written,
                bytes.len() - written,
                bytes.len()
            );
            written += step.written;
            steps += 1;
        }
        assert_eq!(written, bytes.len(), "the steps' bytes add up to the frame");
        assert!(steps > 1, "the frame takes more than one step");
    }
}
