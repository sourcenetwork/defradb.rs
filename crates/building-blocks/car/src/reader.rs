//! The reader: compressed bytes in, backup events out.
//!
//! The reader takes a file as it arrives and decompresses one frame at a time,
//! handing the CAR bytes it recovers to the section reader. Every block is
//! checked against its CID, the trailer is recomputed over the sections read,
//! the seek table is checked against the frames it saw, and the first section
//! must be the header the CAR root names.
//!
//! A frame is decompressed only when the event queue is empty, and a frame never
//! holds more than `max_frame` bytes. [`ArchiveReader::feed`] refuses a chunk
//! that would leave more compressed input held than one frame takes on the wire
//! ([`Error::InputBackpressure`]), so the caller's discipline is: feed at most
//! [`ArchiveReader::input_room`] bytes, take events until
//! [`ArchiveReader::next_event`] answers `None`, then feed the next chunk. The
//! reader then holds at most the input bound (its buffer may keep twice what it
//! holds while it grows), the frame being decompressed, one frame's sections
//! (buffered, and as events at most [`MAX_QUEUED`] of them at a time, holding
//! at most `max_frame` bytes between them plus the one event that crossed it),
//! and the seek table while it is read.
//! A frame compressed to more bytes than that bound — never one this codec
//! writes, since a frame of at most `max_frame` bytes compresses to no more —
//! is refused however it is fed.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use cid::Cid;
use ipld_core::ipld::Ipld;

use crate::error::{Error, Result};
use crate::frames::FrameReader;
use crate::frames::SeekTable;
use crate::record::kind::{read_fields, Kind};
use crate::record::{
    known_major, HeaderRecord, IndexDef, IndexField, LensRef, Record, RecordKind, RelationField,
    StateRecord, TrailerRecord, UncarriedField, FORMAT_MAJOR_AWAITED, FORMAT_MINOR,
};
use crate::section::{record_cid_is, verify_block, CarHeader, SectionReader};
use crate::trailer::TrailerDigest;
use crate::{MAX_FRAME, MAX_SECTION};

/// The most events the reader queues at once.
///
/// A frame can hold far more sections than it is worth keeping events for: an
/// empty block's section is its CID alone, a few dozen bytes, while its event
/// takes a queue slot of `size_of::<(Event, usize)>()` bytes whatever it holds.
/// A frame's sections become events only while fewer than this many wait; the
/// rest stay in the frame's buffer, which the hold already counts, until the
/// queue is taken. The queue's slots are counted in the hold too.
///
/// The count is one bound; what the events hold is the other. A record decodes
/// to more than its bytes — a state record's index config of nulls is 96 bytes
/// a null — so a frame of records each within the record budget can still
/// decode to many times the frame. Sections become events only while what the
/// queued events hold is under `max_frame`, so the queue holds at most that
/// plus the one event that crossed it, which the record budget bounds.
const MAX_QUEUED: usize = 4096;

/// The bounds a reader enforces on a file's parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReaderOptions {
    /// The most bytes one frame may decompress to.
    pub max_frame: usize,
    /// The most bytes one section may hold.
    pub max_section: usize,
}

impl Default for ReaderOptions {
    fn default() -> Self {
        Self {
            max_frame: MAX_FRAME,
            max_section: MAX_SECTION,
        }
    }
}

/// What the reader found in the file.
///
/// A record is the largest variant and the one a walk yields for every section
/// of a file; boxing it would allocate once per record for the size the format
/// gives a version's state record.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The header record, whose CID the CAR root names.
    ///
    /// Shared with the reader, which keeps the file's one copy for
    /// [`ArchiveReader::header`]: the header is large enough that a second copy
    /// of it would be a second allocation the file's bytes do not pay for. The
    /// reader's own reference keeps it alive, so its bytes count in
    /// [`ArchiveReader::buffered_len`] for as long as the reader does, whether
    /// or not this event is taken.
    Header(Arc<HeaderRecord>),
    /// A block: a document's or a collection's bytes, checked against its CID.
    Block { cid: Cid, bytes: Vec<u8> },
    /// A doc, coll or state record.
    Record(Record),
    /// A block this reader does not know, from a newer minor version.
    ///
    /// Its bytes are checked against its CID and folded into the trailer digest
    /// like any other block's, so a newer minor stays readable.
    Unknown { cid: Cid },
    /// The trailer, checked against the sections before it, and its CID: the one
    /// the section carries, which the decoded record's own bytes reproduce only
    /// when it holds no field this version does not know.
    ///
    /// Its seal, when it has one, is not checked here: the reader has no
    /// verdict on who signed a file, which is the verifier's
    /// (`crates/database/db/src/backup/seal.rs`).
    Trailer { record: TrailerRecord, cid: Cid },
    /// The file ended cleanly after its trailer and its seek table.
    End,
}

/// Reads a backup as its bytes arrive.
#[derive(Debug)]
pub struct ArchiveReader {
    frames: FrameReader,
    sections: SectionReader,
    /// The events waiting to be taken, each with the bytes it holds.
    events: VecDeque<(Event, usize)>,
    /// The sum of the queued events' held bytes.
    queued: usize,
    /// The most the queued events may hold before no more sections become
    /// events: the reader's `max_frame`.
    max_queued: usize,
    /// The frame whose sections are still being read into events, by index.
    in_frame: Option<usize>,
    digest: TrailerDigest,
    root: Option<Cid>,
    header: Option<Arc<HeaderRecord>>,
    /// The bytes the header's value holds, counted while the reader keeps it.
    header_held: usize,
    seek_table: Option<SeekTable>,
    frames_seen: usize,
    saw_trailer: bool,
    peak: usize,
    /// The refusal that stopped the file, kept as its own message so every later
    /// call answers it once over, and nothing is read or accepted past it.
    failed: Option<String>,
    ended: bool,
    closed: bool,
}

impl ArchiveReader {
    /// A reader over the given options.
    pub fn new(options: ReaderOptions) -> Result<Self> {
        Ok(Self {
            frames: FrameReader::new(options.max_frame)?,
            sections: SectionReader::new(options.max_section),
            events: VecDeque::new(),
            queued: 0,
            max_queued: options.max_frame,
            in_frame: None,
            digest: TrailerDigest::new(),
            root: None,
            header: None,
            header_held: 0,
            seek_table: None,
            frames_seen: 0,
            saw_trailer: false,
            peak: 0,
            failed: None,
            ended: false,
            closed: false,
        })
    }

    /// The header record, once the first section is read.
    pub fn header(&self) -> Option<&HeaderRecord> {
        self.header.as_deref()
    }

    /// The root the CAR header named, which is the header record's CID.
    pub fn root(&self) -> Option<Cid> {
        self.root
    }

    /// The seek table, once the file ends.
    pub fn seek_table(&self) -> Option<&SeekTable> {
        self.seek_table.as_ref()
    }

    /// The bytes the reader holds: the compressed input not yet decompressed,
    /// the frame being decompressed, the section buffer, the events waiting to
    /// be returned and the seek table once it is read.
    ///
    /// The compressed input is the bytes [`ArchiveReader::feed`] took and the
    /// decoder has not yet consumed, so it is compressed bytes, not the CAR
    /// stream they stand for. Each buffer's capacity counts, since that is
    /// memory the reader keeps: the event queue's too, a slot for each event it
    /// has room for, whatever the event holds. A queued event counts what its own
    /// value holds as well —
    /// a block's bytes, a record's decoded fields, the header's collections and
    /// parents — which is what makes a decode the reader queued visible in its
    /// hold rather than only in its allocator. The header is one value shared by
    /// the reader and its event, so it is counted once, by the reader, which
    /// keeps it for [`ArchiveReader::header`] after its event is taken. zstd's own
    /// window, which `max_frame` bounds, is the decompressor's and is not counted
    /// here.
    pub fn buffered_len(&self) -> usize {
        let table = self.seek_table.as_ref().map_or(0, SeekTable::held);
        self.frames.input_capacity()
            + self.frames.decoding()
            + self.sections.capacity()
            + self.events.capacity() * std::mem::size_of::<(Event, usize)>()
            + self.queued
            + self.header_held
            + table
    }

    /// Queues an event, counting the bytes it holds, and answers what those are.
    ///
    /// The count is the event's own value, not the section buffer it came from:
    /// a section's bytes are released once its event is queued, and what the
    /// reader then holds is what the event itself keeps alive.
    fn push(&mut self, event: Event) -> usize {
        let held = held(&event);
        self.queued += held;
        self.events.push_back((event, held));
        held
    }

    /// The most bytes [`ArchiveReader::buffered_len`] reported since the reader
    /// was made, its peak memory.
    pub fn peak_len(&self) -> usize {
        self.peak
    }

    /// Adds bytes to the file read so far.
    ///
    /// Nothing is decompressed here: a caller that wants events asks for them.
    /// A chunk that would leave more compressed input held than the reader's
    /// bound is refused with [`Error::InputBackpressure`], and a refused chunk is
    /// not buffered; that refusal is the chunk's, not the file's, so the reader
    /// takes the next one. The discipline is to feed at most
    /// [`ArchiveReader::input_room`] bytes, drain events with
    /// [`ArchiveReader::next_event`] until it answers `None`, then feed the next
    /// chunk, which is how the one-frame bound holds even when a whole file is
    /// handed over at once.
    ///
    /// Any other refusal is the file's: it is kept, and every later call repeats
    /// it rather than taking input for a stream that was already refused.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<()> {
        // A refusal the file met while events were taken is the file's here too,
        // whether or not the frame reader saw it: nothing is accepted after it.
        if let Some(error) = &self.failed {
            return Err(Error::AfterFailure(error.clone()));
        }
        if self.ended {
            return Err(Error::FeedAfterEnd);
        }
        // A chunk the input bound refused consumed nothing, so it is the chunk's
        // refusal and another can follow. Any other refusal — bytes after the
        // seek table — is the file's, and the frame reader keeps it: its own
        // `feed` answers it to every later call and offers no room for more.
        self.frames.feed(bytes)?;
        // The bytes just taken can be the most the reader holds, even before a
        // frame completes.
        self.note_peak();
        Ok(())
    }

    /// Keeps `error` as the file's last word, and answers it.
    ///
    /// The message is unwrapped first, so a reader that meets a refusal its
    /// frame reader already kept answers it once, not once per layer.
    fn refuse(&mut self, error: Error) -> Error {
        if self.failed.is_none() {
            self.failed = Some(error.unlatched());
        }
        error
    }

    /// How many compressed bytes [`ArchiveReader::feed`] takes before its events
    /// are drained: one frame's bytes on the wire, plus the seek table's.
    ///
    /// Zero means the input ended, or the reader already refused the file; it
    /// does not otherwise say the file is complete. Once the seek table has been
    /// taken, the room is not zero: bytes after the table must reach
    /// [`ArchiveReader::feed`], which refuses them, rather than be left unread by
    /// a caller that read only the room offered. A caller stops on its own
    /// source's end and calls [`ArchiveReader::end`] itself.
    pub fn input_room(&self) -> usize {
        if self.failed.is_some() {
            return 0;
        }
        self.frames.input_room()
    }

    /// Signals that no more bytes will arrive.
    pub fn end(&mut self) {
        self.ended = true;
        self.frames.end();
    }

    /// The next event, or `None` once the file ended.
    ///
    /// Once [`ArchiveReader::end`] is called this refuses a file that stops
    /// before its trailer, and checks the trailer and the seek table.
    ///
    /// A failure is the file's last word: the reader latches it and answers the
    /// same error to every later call, so an event it had queued is not handed
    /// out after the stream it belongs to was refused, and no later frame can
    /// complete what the refusal named.
    pub fn next_event(&mut self) -> Result<Option<Event>> {
        if let Some(error) = &self.failed {
            return Err(Error::AfterFailure(error.clone()));
        }
        loop {
            if let Some((event, held)) = self.events.pop_front() {
                self.queued -= held;
                return Ok(Some(event));
            }
            match self.advance() {
                Ok(moved) => {
                    if !moved && self.events.is_empty() {
                        return Ok(None);
                    }
                }
                Err(error) => {
                    // The refusal is kept before the answer: every later call
                    // meets it first, so no event still queued is ever handed out
                    // and its bytes are released with the reader.
                    let error = self.verdict(error);
                    return Err(self.refuse(error));
                }
            }
        }
    }

    /// Every event left, after no more bytes will arrive.
    ///
    /// This collects: it ends the file and takes events until `next_event`
    /// answers `None`, so its answer holds every event after the ones already
    /// taken. One permitted feed can hold many highly compressed frames, so that
    /// can be far more than the one frame the streaming bound describes. A caller
    /// that must bound its memory takes each event with [`ArchiveReader::end`]
    /// then [`ArchiveReader::next_event`], releasing it before the next.
    pub fn finish(&mut self) -> Result<Vec<Event>> {
        self.end();
        let mut events = Vec::new();
        while let Some(event) = self.next_event()? {
            events.push(event);
        }
        Ok(events)
    }

    /// Takes the stream one step further: one frame decompressed, or the seek
    /// table read, or the file closed. The answer says whether anything moved.
    fn advance(&mut self) -> Result<bool> {
        if self.closed {
            return Ok(false);
        }
        if let Some(index) = self.in_frame {
            return self.drain_frame(index);
        }
        let frame = match self.frames.next_frame() {
            Ok(frame) => frame,
            Err(error) => {
                // A frame that stopped part way still holds bytes this reader
                // keeps, so the hold is measured before the failure is raised.
                self.note_peak();
                return Err(error);
            }
        };
        if let Some((frame, _entry)) = frame {
            let index = self.frames_seen;
            self.frames_seen += 1;
            self.sections.push(frame);
            self.in_frame = Some(index);
            self.note_peak();
            return self.drain_frame(index);
        }
        // A frame that paused part way holds the bytes it decompressed so far,
        // so the hold is measured before the call answers "not yet".
        self.note_peak();
        if let Some(table) = self.frames.take_seek_table()? {
            table.verify(self.frames.seen())?;
            self.seek_table = Some(table);
            self.note_peak();
            return Ok(true);
        }
        if self.ended {
            self.close()?;
            return Ok(!self.events.is_empty());
        }
        Ok(false)
    }

    /// Records the current hold if it is the largest so far.
    fn note_peak(&mut self) {
        let held = self.buffered_len();
        if held > self.peak {
            self.peak = held;
        }
    }

    /// Until the header record is accepted, nothing says the file is a backup,
    /// so a failure that the file's own bytes explain is "not a backup".
    ///
    /// A CID mismatch, a truncation, a corrupt frame and a wrong root stay as
    /// they are: those say the file is a damaged backup.
    fn verdict(&self, error: Error) -> Error {
        if self.header.is_some() {
            return error;
        }
        match error {
            // A file whose first sections are not a CARv1 of one tag-42 root
            // holding a backup block is some other file, whatever it holds.
            Error::CarHeader(_)
            | Error::CarVersion(_)
            | Error::CarRoots
            | Error::InvalidCid
            | Error::SectionShorterThanCid { .. }
            | Error::VarintNotMinimal
            | Error::VarintOverflow
            | Error::SectionTooLong { .. }
            | Error::FrameTooLarge(0)
            | Error::FrameOverWire(0)
            | Error::SeekTable(_)
            | Error::FrameSplitsSection(0) => Error::NotABackup,
            other => other,
        }
    }

    /// The frame at `index`'s sections, as events, until the queue is full or
    /// the frame is read.
    fn drain_frame(&mut self, index: usize) -> Result<bool> {
        // A section error is sampled before it is raised: the sections this
        // frame yielded are still queued events, and the hold is at its largest
        // for this frame right now.
        let drained = self.drain_sections();
        self.note_peak();
        if !drained? {
            // The queue is full: the rest of the frame waits in its buffer until
            // the events before it are taken.
            return Ok(true);
        }
        self.in_frame = None;
        if !self.sections.is_empty() {
            // The writer cuts frames only between sections, so a resume from
            // this frame would start mid-block.
            return Err(Error::FrameSplitsSection(index));
        }
        // The moved-in frame is released once its sections are events.
        self.sections.release();
        Ok(true)
    }

    /// Whole sections buffered so far, as events, while fewer than
    /// [`MAX_QUEUED`] wait and what they hold is under `max_frame`; the answer
    /// says whether every whole section was read.
    fn drain_sections(&mut self) -> Result<bool> {
        while self.events.len() < MAX_QUEUED && self.queued < self.max_queued {
            if !self.parse_section()? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// One whole section of the CAR stream, if one is buffered.
    ///
    /// The answer says whether a section was consumed; a section that yields no
    /// event (the CAR header) still counts, so the caller keeps reading.
    fn parse_section(&mut self) -> Result<bool> {
        if !self.sections.header_taken() {
            let Some(header) = self.sections.take_header()? else {
                return Ok(false);
            };
            // Without a readable CAR header nothing names what follows, so a
            // file whose first item is not one is not a backup at all.
            let car_header = CarHeader::decode(&header)?;
            self.root = Some(car_header.root()?);
            return Ok(true);
        }
        let Some(section) = self.sections.next_section()? else {
            return Ok(false);
        };
        if self.saw_trailer {
            return Err(Error::SectionAfterTrailer);
        }
        if self.header.is_none() {
            // The first section is a backup header or the file is not a backup;
            // a raw or dag-pb block reads as one before its CID is checked.
            self.parse_first(section.cid, section.data)?;
            return Ok(true);
        }
        // The CID comes first: a block whose bytes were changed is that damage,
        // not an unknown record.
        verify_block(&section.cid, &section.data)?;
        let fields = read_fields(&section.data)?;
        let kind = fields.kind;
        match kind {
            Some(Kind::Known(crate::record::HEADER)) => Err(Error::SecondHeader),
            Some(Kind::Known(crate::record::TRAILER)) => {
                // The trailer is not part of its own digest.
                let trailer = TrailerRecord::decode(&section.data)?;
                self.digest.verify(&trailer)?;
                self.saw_trailer = true;
                self.push(Event::Trailer {
                    record: trailer,
                    cid: section.cid,
                });
                Ok(true)
            }
            Some(Kind::Known(crate::record::STATE)) => {
                self.push_state(section.cid, section.data, fields.subkind)?;
                Ok(true)
            }
            Some(Kind::Known(_)) => {
                let kind = RecordKind::of(kind.as_ref().expect("a known kind"));
                let record = Record::decode(&section.data, kind.expect("a known record kind"))?;
                self.digest.section(&section.cid, section.data.len());
                self.push(Event::Record(record));
                Ok(true)
            }
            Some(Kind::Unknown(value)) => {
                self.push_unknown(section.cid, section.data, value)?;
                Ok(true)
            }
            None => {
                self.digest.section(&section.cid, section.data.len());
                self.push(Event::Block {
                    cid: section.cid,
                    bytes: section.data,
                });
                Ok(true)
            }
        }
    }

    /// The file's first section: a backup header record, whose CID the CAR root
    /// names.
    ///
    /// The CID is checked first: a block that is not the shape a backup writes
    /// is another file's, and a block whose bytes changed under its CID is a
    /// damaged backup, whether or not its fields still read.
    fn parse_first(&mut self, cid: Cid, data: Vec<u8>) -> Result<()> {
        if !record_cid_is(&cid) {
            // A block another CAR holds, whose CID a backup never writes.
            return Err(Error::NotABackup);
        }
        // The block's own bytes next: one that changed under its CID is a
        // damaged backup, whatever its fields would read as.
        verify_block(&cid, &data)?;
        // The major version before the rest: a major this codec does not read may
        // have changed the header's shape, and an extension it allows may nest
        // past the decoder's budget, so classifying the fields first would answer
        // a depth refusal where the version is what is wrong. The version is
        // found by scanning the map's keys, which spends none of that budget.
        if let Some(major) = crate::record::scan_major(&data) {
            if !known_major(major) {
                return Err(Error::UnsupportedVersion(major));
            }
        }
        let fields = read_fields(&data)?;
        if fields.kind != Some(Kind::Known(crate::record::HEADER)) {
            return Err(Error::NotABackup);
        }
        if self.root != Some(cid) {
            return Err(Error::HeaderRootMismatch);
        }
        let header = Arc::new(HeaderRecord::decode(&data)?);
        self.digest.section(&cid, data.len());
        // One value, shared: the reader keeps it for `header()`, and the event
        // hands it to the caller without a second copy of its collections. The
        // reader's reference is what keeps it alive, so the reader counts it.
        self.header_held = header_held(&header);
        self.header = Some(Arc::clone(&header));
        self.push(Event::Header(header));
        Ok(())
    }

    /// A state record, whose sub-kind decides its shape.
    fn push_state(&mut self, cid: Cid, data: Vec<u8>, subkind: Option<String>) -> Result<()> {
        match subkind {
            None => Err(Error::UnknownRecord(String::from("state"))),
            Some(kind) => match StateRecord::decode(&data, &kind) {
                Ok(record) => {
                    // A file of major 1 names no awaited object: one there
                    // would be skipped by a reader that only reads major 1,
                    // which would then open what the record keeps closed.
                    let major = self.header.as_ref().map(|header| header.major);
                    if matches!(record, StateRecord::Awaited(_))
                        && major != Some(FORMAT_MAJOR_AWAITED)
                    {
                        return Err(Error::AwaitedOutsideItsMajor(major.unwrap_or_default()));
                    }
                    self.digest.section(&cid, data.len());
                    self.push(Event::Record(Record::State(record)));
                    Ok(())
                }
                Err(Error::UnknownRecord(value)) => self.push_unknown(cid, data, value),
                Err(other) => Err(other),
            },
        }
    }

    /// A block of a kind this version does not read.
    ///
    /// A minor version up to this one's has no room for new kinds, so the block
    /// is refused; a newer one may, and the block is reported instead.
    fn push_unknown(&mut self, cid: Cid, data: Vec<u8>, value: String) -> Result<()> {
        let minor = self
            .header
            .as_ref()
            .map_or(FORMAT_MINOR, |header| header.minor);
        if minor > FORMAT_MINOR {
            // A newer minor may define kinds, so the block is reported.
            self.digest.section(&cid, data.len());
            self.push(Event::Unknown { cid });
            return Ok(());
        }
        Err(Error::UnknownRecord(value))
    }

    /// Refuses a file that stops short, and checks the seek table against the
    /// frames read.
    fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        if !self.saw_trailer {
            if self.header.is_none() {
                // A stream that stops inside a frame, or part way into a zstd
                // frame's bytes, may be a backup cut short. Whole frames with no
                // backup header, and bytes that never began a frame, are
                // another file.
                let cut = self.frames.is_inside_frame()
                    || (self.frames.started() && !self.frames.pending().is_empty());
                if cut {
                    return Err(Error::Truncated);
                }
                return Err(Error::NotABackup);
            }
            return Err(Error::Truncated);
        }
        // A file cut inside its seek table has no table yet, which is the same
        // answer as a file without one.
        let Some(table) = self.seek_table.take() else {
            return Err(Error::MissingSeekTable);
        };
        table.verify(self.frames.seen())?;
        self.seek_table = Some(table);
        self.closed = true;
        self.push(Event::End);
        Ok(())
    }
}

/// The bytes one event's own value holds.
///
/// A queued event is what the reader keeps alive once its section buffer is
/// released, so this is the event's memory: the bytes it owns, the capacity of
/// every vector it holds, and the strings and values inside those. Fixed-size
/// fields — a `Cid`'s array, a `bool`, an integer — are the event's own and take
/// no separate allocation.
fn held(event: &Event) -> usize {
    match event {
        Event::Block { bytes, .. } => bytes.capacity(),
        // The reader's own reference holds this value, and counts it.
        Event::Header(_) => 0,
        Event::Record(record) => record_held(record),
        Event::Trailer { .. } | Event::Unknown { .. } | Event::End => 0,
    }
}

fn header_held(header: &HeaderRecord) -> usize {
    let names: usize = header.collections.iter().map(|name| name.capacity()).sum();
    header.collections.capacity() * std::mem::size_of::<String>()
        + names
        + header.node.capacity()
        + header.parents.capacity() * std::mem::size_of::<Cid>()
}

fn record_held(record: &Record) -> usize {
    match record {
        Record::Header(header) => header_held(header),
        Record::Doc(doc) => doc.heads.capacity() * std::mem::size_of::<Cid>(),
        Record::Coll(coll) => coll.heads.capacity() * std::mem::size_of::<Cid>(),
        Record::State(state) => state_held(state),
        Record::Trailer(_) => 0,
    }
}

fn state_held(state: &StateRecord) -> usize {
    match state {
        StateRecord::Version(version) => {
            let indexes: usize = version
                .indexes
                .iter()
                .map(|index| {
                    let fields: usize = index
                        .fields
                        .iter()
                        .map(|field| field.name.capacity() + std::mem::size_of::<IndexField>())
                        .sum();
                    index.name.capacity()
                        + fields
                        + index.fields.capacity() * std::mem::size_of::<IndexField>()
                        + ipld_held(&index.config)
                })
                .sum();
            let encrypted: usize = version
                .encrypted_indexes
                .iter()
                .map(|name| name.capacity())
                .sum();
            let relations: usize = version
                .relations
                .iter()
                .map(|relation| {
                    relation.name.capacity()
                        + relation.relation_name.capacity()
                        + relation.uncarried.as_ref().map_or(0, uncarried_held)
                })
                .sum();
            let order: usize = version.field_order.iter().map(|name| name.capacity()).sum();
            indexes
                + version.indexes.capacity() * std::mem::size_of::<IndexDef>()
                + encrypted
                + version.encrypted_indexes.capacity() * std::mem::size_of::<String>()
                + version.policy.as_ref().map_or(0, |policy| {
                    policy.id.capacity() + policy.resource.capacity() + 64
                })
                + relations
                + version.relations.capacity() * std::mem::size_of::<RelationField>()
                + order
                + version.field_order.capacity() * std::mem::size_of::<String>()
        }
        StateRecord::Policy(policy) => policy.id.capacity() + policy.body.capacity(),
        StateRecord::Relationship(relationship) => {
            relationship.policy.capacity()
                + relationship.resource.capacity()
                + relationship.object.capacity()
                + relationship.relation.capacity()
                + relationship.subject.capacity()
        }
        StateRecord::Lens(lens) => {
            let lenses: usize = lens
                .lenses
                .iter()
                .map(|lens| map_held(&lens.arguments))
                .sum();
            lenses + lens.lenses.capacity() * std::mem::size_of::<LensRef>()
        }
        StateRecord::Awaited(awaited) => {
            awaited.policy.capacity() + awaited.resource.capacity() + awaited.object.capacity()
        }
    }
}

/// The bytes an uncarried field holds beyond its own slot, which is its
/// relation's: its ID and custom CRDT name. Its target is an enum whose
/// collection ID is a `Cid` kept inline, so its slot already counts it.
fn uncarried_held(uncarried: &UncarriedField) -> usize {
    uncarried.id.capacity()
        + uncarried
            .custom_crdt
            .as_ref()
            .map_or(0, |name| name.capacity())
}

/// The bytes an opaque value holds beyond its own slot, which is its holder's:
/// every string, every list's slots, every map's nodes, and what each item
/// inside them holds.
fn ipld_held(value: &Ipld) -> usize {
    match value {
        Ipld::Null | Ipld::Bool(_) | Ipld::Integer(_) | Ipld::Float(_) | Ipld::Link(_) => 0,
        Ipld::Bytes(bytes) => bytes.capacity(),
        Ipld::String(string) => string.capacity(),
        Ipld::List(items) => {
            items.capacity() * std::mem::size_of::<Ipld>()
                + items.iter().map(ipld_held).sum::<usize>()
        }
        Ipld::Map(entries) => map_held(entries),
    }
}

/// The bytes a map of opaque values holds: its B-tree nodes, whose slots hold
/// its keys and values, then every key's bytes and what every value holds.
fn map_held(entries: &BTreeMap<String, Ipld>) -> usize {
    let nodes = crate::record::budget::map_nodes(entries.len() as u64);
    usize::try_from(nodes).unwrap_or(usize::MAX)
        + entries
            .iter()
            .map(|(name, value)| name.capacity() + ipld_held(value))
            .sum::<usize>()
}
