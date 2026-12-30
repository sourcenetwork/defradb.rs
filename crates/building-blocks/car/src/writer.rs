//! Writing a backup: sections in, one compressed frame at a time out.
//!
//! The writer builds one section at a time and hands it to the frame writer, so
//! the section and frame buffers it holds never exceed one frame plus one
//! section. Two things grow with the archive rather than with a frame: the seek
//! table's entries, one `SeekTableEntry` a frame (eight bytes) kept until
//! `finish`, and the encoded table `finish` returns. Each call returns the
//! chunks it finished, which the caller writes wherever it likes.

use cid::Cid;

use crate::error::{Error, Result};
use crate::frames::FrameWriter;
use crate::record::{
    known_major, HeaderRecord, Record, RecordKind, StateRecord, TrailerRecord, FORMAT_MAJOR_AWAITED,
};
use crate::section::{record_cid, verify_block, CarHeader};
use crate::trailer::Seal;
use crate::trailer::TrailerDigest;
use crate::varint;
use crate::{MAX_FRAME, MAX_SECTION};

/// How large a frame grows before compression, and how hard it is compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriterOptions {
    /// The uncompressed bytes a frame aims for. A single section bigger than
    /// this is a frame of its own.
    pub frame_target: usize,
    /// The zstd compression level.
    pub compression_level: i32,
    /// The most bytes one section may hold, which a reader must accept.
    pub max_section: usize,
}

impl Default for WriterOptions {
    fn default() -> Self {
        Self {
            frame_target: 4 << 20,
            compression_level: 3,
            max_section: MAX_SECTION,
        }
    }
}

/// A finished archive: the CID that names it, its trailer and its last chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finish {
    /// The trailer's CID, which names the backup.
    pub trailer: Cid,
    /// The trailer record itself.
    pub trailer_record: TrailerRecord,
    /// The last frame and the seek table.
    pub chunks: Vec<Vec<u8>>,
}

/// The seal a writer puts on its trailer (`defra.backup.car.seal`).
///
/// A sealer signs the trailer's claims: its counts and its digest. It is
/// handed the claims alone, so it never needs the file's bytes. Its refusal is
/// the archive's [`Error::Seal`], which carries the sealer's own text.
pub trait Sealer {
    /// The seal over `trailer`'s claims, or `None` for a file this writer's
    /// node leaves unsealed.
    fn seal(&self, trailer: &TrailerRecord) -> Result<Option<Seal>>;
}

/// A sealer that makes no seal: the trailer of a node with no identity.
pub struct NoSeal;

impl Sealer for NoSeal {
    fn seal(&self, _trailer: &TrailerRecord) -> Result<Option<Seal>> {
        Ok(None)
    }
}

/// Writes a backup archive: a header, then blocks and records, then a trailer.
#[derive(Debug)]
pub struct ArchiveWriter {
    frames: FrameWriter,
    section: Vec<u8>,
    digest: TrailerDigest,
    max_section: usize,
    header_cid: Option<Cid>,
    /// The major the header names, once it is written.
    major: Option<u32>,
    finished: bool,
}

impl ArchiveWriter {
    /// A writer over the given options.
    ///
    /// The options must describe files a reader with the defaults reads: a
    /// section no bigger than the readers' maximum, and a frame that cannot grow
    /// over it either.
    pub fn new(options: WriterOptions) -> Result<Self> {
        if options.max_section > MAX_SECTION {
            return Err(Error::WriterSectionBounds {
                max_section: options.max_section,
                max: MAX_SECTION,
            });
        }
        let frame_target = options.frame_target.max(1);
        // A frame holds the target's pending bytes plus one whole section: a
        // section is at most `max_section` bytes plus the varint naming its
        // length, which takes as many bytes as that length's value needs.
        let prefix = varint::encoded_len(options.max_section as u64);
        let largest_frame = frame_target
            .saturating_add(options.max_section)
            .saturating_add(prefix);
        if largest_frame > MAX_FRAME {
            return Err(Error::WriterBounds {
                frame_target,
                max_section: options.max_section,
                max: MAX_FRAME,
            });
        }
        Ok(Self {
            frames: FrameWriter::new(frame_target, options.compression_level)?,
            section: Vec::new(),
            digest: TrailerDigest::new(),
            max_section: options.max_section,
            header_cid: None,
            major: None,
            finished: false,
        })
    }

    /// The CAR bytes held but not yet framed.
    ///
    /// It never grows past the frame target plus the largest section written.
    pub fn buffered_len(&self) -> usize {
        self.frames.buffered()
    }

    /// The number of frames finished so far, which `finish` keeps.
    pub fn frames(&self) -> usize {
        self.frames.frames()
    }

    /// The header record's CID, once the header is written.
    pub fn header_cid(&self) -> Option<Cid> {
        self.header_cid
    }

    /// Writes the CAR header and the header record, whose CID the header roots.
    ///
    /// The record's whole section is size-checked, and its decode weighed against
    /// the budget the reader applies, before the CAR header is buffered, and the
    /// header CID is set only once the record is buffered, so a refused header
    /// leaves the writer as it was and a smaller one can be written instead.
    pub fn header(&mut self, record: &HeaderRecord) -> Result<Vec<Vec<u8>>> {
        if self.header_cid.is_some() {
            return Err(Error::SecondHeaderWrite);
        }
        if self.finished {
            return Err(Error::WriterFinished);
        }
        // A header of another major is one this codec's own reader refuses, so
        // writing it would only make a file nothing here can read.
        if !known_major(record.major) {
            return Err(Error::UnsupportedVersion(record.major));
        }
        let bytes = record.encode()?;
        let cid = record_cid(&bytes)?;
        // The record's whole section and its decode are checked before anything
        // is written, so a header a reader would refuse leaves the writer
        // untouched and a smaller header can still be written instead.
        self.check_section(cid.encoded_len() + bytes.len())?;
        crate::record::budget::check(&bytes)?;
        let car_header = CarHeader::new(cid).encode()?;
        let mut chunks = self.section(&car_header)?;
        chunks.append(&mut self.push_section(&cid, &bytes)?);
        // Set only once the header record is buffered: `finish` names the CAR
        // root by this CID, so a header that failed must not be named.
        self.header_cid = Some(cid);
        self.major = Some(record.major);
        Ok(chunks)
    }

    /// Writes one block, refusing bytes that do not match their CID.
    ///
    /// Only a payload goes here. A record names its kind with a `$dbk` and has a
    /// call of its own, so the reader would decode it by that kind while this
    /// path counted it as an opaque block: a second header, for one, would make
    /// the whole archive unreadable. The kind is the reader's own test.
    ///
    /// A block over the section bound is refused before its CID is checked and
    /// its kind read: no bytes that size can be written either way, so hashing
    /// or scanning them first is work whose answer is already known.
    pub fn block(&mut self, cid: &Cid, bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
        self.check_open()?;
        self.check_section(cid.encoded_len() + bytes.len())?;
        verify_block(cid, bytes)?;
        if let Some(kind) = crate::record_kind(bytes)? {
            return Err(Error::WriterOwnsRecord {
                kind: match kind {
                    crate::record::kind::Kind::Known(name) => name.to_string(),
                    crate::record::kind::Kind::Unknown(name) => name,
                },
            });
        }
        self.push_section(cid, bytes)
    }

    /// Writes one record as a block of the archive.
    ///
    /// The header and the trailer have calls of their own.
    pub fn record(&mut self, record: &Record) -> Result<Vec<Vec<u8>>> {
        self.check_open()?;
        if matches!(record, Record::Header(_) | Record::Trailer(_)) {
            return Err(Error::WriterOwnsRecord {
                kind: record.kind().as_str().to_string(),
            });
        }
        let bytes = record.encode()?;
        if let Record::State(state) = record {
            // Only a file of major 2 holds an awaited object, which the
            // reader refuses anywhere else.
            if matches!(state, StateRecord::Awaited(_)) && self.major != Some(FORMAT_MAJOR_AWAITED)
            {
                return Err(Error::AwaitedOutsideItsMajor(
                    self.major.unwrap_or_default(),
                ));
            }
            check_state_bytes(state, &bytes)?;
        } else {
            // A doc or coll record is a fixed shape of CIDs, which no decode can
            // refuse for nesting, but a long enough heads list is over the budget
            // the reader weighs every record against.
            crate::record::budget::check(&bytes)?;
        }
        let cid = record_cid(&bytes)?;
        self.push_section(&cid, &bytes)
    }

    /// Writes the trailer and the seek table, and names the backup by the
    /// trailer's CID.
    pub fn finish(&mut self) -> Result<Finish> {
        self.finish_sealed(&NoSeal)
    }

    /// Writes the trailer, sealed by `sealer` when it makes a seal, and the
    /// seek table, and names the backup by the sealed trailer's CID
    /// (`defra.backup.car.seal`).
    ///
    /// The sealer is handed the trailer's claims, never its bytes: the seal
    /// signs those claims, so a seal is the same over a file however its
    /// record is encoded.
    pub fn finish_sealed(&mut self, sealer: &dyn Sealer) -> Result<Finish> {
        let claims = self.claims()?;
        self.finish_with(sealer.seal(&claims)?.as_ref())
    }

    /// The trailer the sections written so far earn: their counts and digest,
    /// with no seal.
    ///
    /// A sealer signs these claims and then hands its seal to
    /// [`finish_with`](Self::finish_with), which is how a sealer that must wait
    /// for a remote signature seals a file without holding the trailer
    /// half-written. Nothing is written here, so a refused seal leaves the
    /// writer as it was.
    pub fn claims(&self) -> Result<TrailerRecord> {
        self.check_open()?;
        Ok(self.digest.trailer())
    }

    /// Writes the trailer of the claims [`claims`](Self::claims) answers, with
    /// `seal` in it when there is one, and the seek table, and names the backup
    /// by the trailer's CID.
    ///
    /// The trailer's decode is weighed against the budget the reader applies
    /// before anything is appended, so a seal a reader would refuse as too
    /// large leaves the writer untouched and a smaller one can be written
    /// instead.
    pub fn finish_with(&mut self, seal: Option<&Seal>) -> Result<Finish> {
        self.check_open()?;
        let claims = self.digest.trailer();
        let trailer_record = match seal {
            Some(seal) => claims.sealed(seal.clone()),
            None => claims,
        };
        let bytes = trailer_record.encode()?;
        crate::record::budget::check(&bytes)?;
        let trailer = record_cid(&bytes)?;
        self.append_section(&trailer, &bytes)?;
        // A failure here is the frame writer's for good, so a later `finish`
        // cannot append a second trailer either: its own `section` call meets the
        // frame writer's refusal before anything reaches the stream.
        let mut chunks = self.frames.section(&self.section)?;
        chunks.extend(self.frames.finish()?.0);
        self.finished = true;
        Ok(Finish {
            trailer,
            trailer_record,
            chunks,
        })
    }

    fn check_open(&self) -> Result<()> {
        if self.finished {
            return Err(Error::WriterFinished);
        }
        if self.header_cid.is_none() {
            return Err(Error::NoHeader);
        }
        Ok(())
    }

    /// Makes the frame at `index` fail to compress the way a heap failure inside
    /// zstd does, which no reachable input makes zstd do.
    #[cfg(test)]
    fn fail_compression_at(&mut self, index: usize) {
        self.frames.fail_compression_at(index);
    }

    /// A length-prefixed item of the stream, with no trailer digest.
    fn section(&mut self, body: &[u8]) -> Result<Vec<Vec<u8>>> {
        self.check_section(body.len())?;
        self.section.clear();
        varint::encode_into(body.len() as u64, &mut self.section);
        self.section.extend_from_slice(body);
        self.frames.section(&self.section)
    }

    /// Refuses a section whose body is longer than the writer's maximum.
    fn check_section(&self, length: usize) -> Result<()> {
        if length > self.max_section {
            return Err(Error::SectionTooLong {
                length: length as u64,
                max: self.max_section,
            });
        }
        Ok(())
    }

    /// Appends a section, frames what is due, and only then folds it into the
    /// trailer digest: a framing failure leaves the digest as it was.
    fn push_section(&mut self, cid: &Cid, payload: &[u8]) -> Result<Vec<Vec<u8>>> {
        self.append_section(cid, payload)?;
        let chunks = self.frames.section(&self.section)?;
        self.digest.section(cid, payload.len());
        Ok(chunks)
    }

    /// The length-prefixed section of a block, with no digest or framing yet.
    fn append_section(&mut self, cid: &Cid, payload: &[u8]) -> Result<()> {
        let length = cid.encoded_len() + payload.len();
        self.check_section(length)?;
        self.section.clear();
        varint::encode_into(length as u64, &mut self.section);
        cid.write_bytes(&mut self.section)?;
        self.section.extend_from_slice(payload);
        Ok(())
    }
}

/// Refuses a state record [`ArchiveWriter::record`] would refuse, with the same
/// error, without a writer: one past the decode budget, naming what in it to
/// shrink ([`Error::StateRecordTooLarge`]), or one nested past the decoder's
/// budget ([`Error::RecordTooDeep`]).
///
/// A caller that must refuse before its file's first byte checks each state
/// record here first, then streams them. The record is encoded and decoded once
/// and nothing of it is kept.
pub fn check_state(state: &StateRecord) -> Result<()> {
    check_state_bytes(state, &state.encode()?)
}

fn check_state_bytes(state: &StateRecord, bytes: &[u8]) -> Result<()> {
    // Weighed first, so a state record past the budget is refused naming what
    // in it to shrink rather than by its size alone.
    if let Some(charge) = crate::record::budget::cost(bytes) {
        if charge > crate::record::budget::MAX_DECODE {
            return Err(state_over_budget(state, charge));
        }
    }
    // A state record carries opaque values — an index's config, a lens's
    // arguments — so a deeply nested one fits a section while the reader's
    // decoder refuses it. It is checked with the reader's own decode, so the two
    // can never disagree about where the budget runs out: the decoder spends
    // more than one step per nested level, so no count kept here could match it.
    Record::decode(bytes, RecordKind::State)?;
    Ok(())
}

/// The refusal of a state record charged `charge`, over the decode budget,
/// naming the record and its largest part.
fn state_over_budget(state: &StateRecord, charge: u64) -> Error {
    let (record, (part, part_charge)) = match state {
        StateRecord::Version(version) => (
            format!(
                "collection {} at version {}",
                version.collection_id, version.version_id
            ),
            version
                .indexes
                .iter()
                .map(|index| {
                    (
                        format!("the config of index `{}`", index.name),
                        charge_of(&index.config),
                    )
                })
                .max_by_key(|(_, charge)| *charge)
                .unwrap_or_else(|| ("its indexes".to_string(), charge)),
        ),
        StateRecord::Lens(lens) => (
            format!(
                "the lens from version {} to version {}",
                lens.source, lens.destination
            ),
            lens.lenses
                .iter()
                .enumerate()
                .map(|(place, lens)| {
                    (
                        format!("the arguments of lens {place} (module {})", lens.wasm),
                        charge_of(&lens.arguments),
                    )
                })
                .max_by_key(|(_, charge)| *charge)
                .unwrap_or_else(|| ("its lenses".to_string(), charge)),
        ),
        StateRecord::Policy(policy) => (
            format!("policy `{}`", policy.id),
            ("its body".to_string(), charge),
        ),
        StateRecord::Relationship(relationship) => (
            format!(
                "the relationship on {} `{}`",
                relationship.resource, relationship.object
            ),
            ("the whole record".to_string(), charge),
        ),
        StateRecord::Awaited(awaited) => (
            format!(
                "the awaited record of {} `{}`",
                awaited.resource, awaited.object
            ),
            ("the whole record".to_string(), charge),
        ),
    };
    Error::StateRecordTooLarge {
        record,
        part,
        part_charge,
        charge,
        max: crate::record::budget::MAX_DECODE,
    }
}

/// What decoding `value` alone is charged, as the budget weighs it.
fn charge_of<T>(value: &T) -> u64
where
    T: serde::Serialize,
{
    serde_ipld_dagcbor::to_vec(value)
        .ok()
        .and_then(|bytes| crate::record::budget::cost(&bytes))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finish_that_fails_after_the_trailer_is_never_retried_into_success() {
        // The trailer is in the stream when the last frame fails to close. A
        // retry would write a second trailer, so the refusal has to be the
        // writer's last word: no `Finish` may name an archive whose stream the
        // caller never got.
        let mut writer = ArchiveWriter::new(WriterOptions {
            frame_target: 1 << 20,
            ..WriterOptions::default()
        })
        .expect("writer");
        writer
            .header(&HeaderRecord::new(
                crate::BackupKind::Full,
                0,
                Vec::new(),
                "peer".to_string(),
                Vec::new(),
            ))
            .expect("header");
        writer.fail_compression_at(writer.frames());
        assert!(matches!(writer.finish(), Err(Error::Compression(_))));
        assert!(
            matches!(writer.finish(), Err(Error::WriterFailed(_))),
            "a failed finish is never retried into a success"
        );
        // And the writer takes nothing more.
        let bytes = b"one block";
        let cid = record_cid(bytes).expect("cid");
        assert!(matches!(
            writer.block(&cid, bytes),
            Err(Error::WriterFailed(_))
        ));
    }

    #[test]
    fn a_section_the_frame_writer_refuses_stops_the_archive() {
        // A compression failure is the frame writer's last word, and the archive
        // writer must not report a later call as if the refused section were in
        // the stream.
        let mut writer = ArchiveWriter::new(WriterOptions {
            frame_target: 1,
            ..WriterOptions::default()
        })
        .expect("writer");
        writer
            .header(&HeaderRecord::new(
                crate::BackupKind::Full,
                0,
                Vec::new(),
                "peer".to_string(),
                Vec::new(),
            ))
            .expect("header");
        writer.fail_compression_at(writer.frames());
        let bytes = b"one block";
        let cid = record_cid(bytes).expect("cid");
        assert!(writer.block(&cid, bytes).is_err());
        assert!(matches!(
            writer.block(&cid, bytes),
            Err(Error::WriterFailed(_))
        ));
        assert!(matches!(writer.finish(), Err(Error::WriterFailed(_))));
    }

    /// The decode budget's boundary for a record whose cost grows by the same
    /// amount with each item: `one` and `two` are the record with one item and
    /// with two, and the answer is the most items its cost admits.
    fn largest(one: &[u8], two: &[u8]) -> usize {
        let one = crate::record::budget::cost(one).expect("walked");
        let two = crate::record::budget::cost(two).expect("walked");
        let each = two - one;
        let base = one - each;
        usize::try_from((crate::record::budget::MAX_DECODE - base) / each).expect("fits")
    }

    /// Writes an archive of `header` and `records`.
    fn archive(header: &HeaderRecord, records: &[Record]) -> Result<Vec<u8>> {
        let mut writer = ArchiveWriter::new(WriterOptions::default())?;
        let mut chunks = writer.header(header)?;
        for record in records {
            chunks.extend(writer.record(record)?);
        }
        chunks.extend(writer.finish()?.chunks);
        Ok(chunks.concat())
    }

    /// Every event of `file`, fed no faster than the reader's input bound.
    fn read_back(file: &[u8]) -> Result<Vec<crate::Event>> {
        let mut reader = crate::ArchiveReader::new(crate::ReaderOptions::default())?;
        let mut events = Vec::new();
        let mut rest = file;
        while !rest.is_empty() {
            let take = reader.input_room().min(rest.len());
            assert!(take > 0, "the reader offers room for the rest of the file");
            reader.feed(&rest[..take])?;
            rest = &rest[take..];
            while let Some(event) = reader.next_event()? {
                events.push(event);
            }
        }
        events.extend(reader.finish()?);
        Ok(events)
    }

    fn small_header() -> HeaderRecord {
        HeaderRecord::new(
            crate::BackupKind::Full,
            0,
            Vec::new(),
            "peer".to_string(),
            Vec::new(),
        )
    }

    fn header_of(names: usize) -> HeaderRecord {
        HeaderRecord::new(
            crate::BackupKind::Full,
            0,
            (0..names)
                .map(|index| format!("collection_{index:09}"))
                .collect(),
            "peer".to_string(),
            Vec::new(),
        )
    }

    fn head() -> Cid {
        record_cid(b"head").expect("cid")
    }

    fn doc_of(heads: usize) -> Record {
        Record::Doc(crate::DocRecord::new(
            record_cid(b"genesis").expect("cid"),
            record_cid(b"collection").expect("cid"),
            vec![head(); heads],
            None,
        ))
    }

    fn coll_of(heads: usize) -> Record {
        Record::Coll(crate::CollRecord::new(
            record_cid(b"collection").expect("cid"),
            vec![head(); heads],
        ))
    }

    #[test]
    fn the_largest_header_the_budget_admits_is_written_and_read_and_one_more_name_is_not() {
        // Collection names of 20 bytes, each charged its slot and its bytes: the
        // most of them the budget admits is a header the writer writes and its
        // reader reads, and one name more is refused by both.
        let most = largest(
            &header_of(1).encode().expect("encodes"),
            &header_of(2).encode().expect("encodes"),
        );
        assert!(most > 280_000, "only {most} names of 20 bytes fit");

        let file = archive(&header_of(most), &[]).expect("the largest header is written");
        let events = read_back(&file).expect("and read");
        let crate::Event::Header(header) = &events[0] else {
            panic!("the header comes first")
        };
        assert_eq!(header.collections.len(), most);

        let over = header_of(most + 1);
        let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
        assert!(matches!(
            writer.header(&over),
            Err(Error::RecordTooLarge { .. })
        ));
        assert_eq!(writer.header_cid(), None, "a refused header leaves no root");
        writer
            .header(&small_header())
            .expect("a smaller header is written instead");
        assert!(matches!(
            HeaderRecord::decode(&over.encode().expect("encodes")),
            Err(Error::RecordTooLarge { .. })
        ));
    }

    #[test]
    fn a_header_of_two_million_empty_names_is_refused_by_the_writer() {
        // Two megabytes of header, well under a section, whose names the reader
        // refuses to build: the writer refuses it first rather than finish an
        // archive its own reader cannot read.
        let header = HeaderRecord::new(
            crate::BackupKind::Full,
            0,
            vec![String::new(); 2 << 20],
            "peer".to_string(),
            Vec::new(),
        );
        let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
        assert!(matches!(
            writer.header(&header),
            Err(Error::RecordTooLarge { .. })
        ));
        assert_eq!(writer.header_cid(), None);
    }

    #[test]
    fn the_largest_doc_record_the_budget_admits_is_written_and_read_and_one_more_head_is_not() {
        let most = largest(
            &doc_of(1).encode().expect("encodes"),
            &doc_of(2).encode().expect("encodes"),
        );
        assert!(most > 250_000, "only {most} heads fit");

        let file =
            archive(&small_header(), &[doc_of(most)]).expect("the largest doc record is written");
        let events = read_back(&file).expect("and read");
        assert!(events.iter().any(|event| matches!(
            event,
            crate::Event::Record(Record::Doc(doc)) if doc.heads.len() == most
        )));

        let over = doc_of(most + 1);
        let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
        writer.header(&small_header()).expect("header");
        assert!(matches!(
            writer.record(&over),
            Err(Error::RecordTooLarge { .. })
        ));
        assert!(matches!(
            Record::decode(&over.encode().expect("encodes"), crate::RecordKind::Doc),
            Err(Error::RecordTooLarge { .. })
        ));
    }

    #[test]
    fn a_seal_too_large_to_decode_is_refused_before_the_trailer_is_written() {
        // A sealer's signature is as long as its signer says, and the trailer
        // that holds it is a record the reader weighs against the budget
        // before it decodes one (`defra.backup.car.seal`). A seal the reader
        // would refuse must leave the writer as it was: nothing appended, so a
        // smaller seal can still finish the same archive.
        struct Oversized;
        impl Sealer for Oversized {
            fn seal(&self, _trailer: &TrailerRecord) -> Result<Option<Seal>> {
                Ok(Some(Seal {
                    sig_type: "EdDSA".to_owned(),
                    identity: b"signer".to_vec(),
                    value: vec![0u8; crate::MAX_SECTION],
                }))
            }
        }
        let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
        writer.header(&small_header()).expect("header");
        assert!(matches!(
            writer.finish_sealed(&Oversized),
            Err(Error::RecordTooLarge { .. })
        ));
        // The writer is untouched: a seal that fits finishes the same archive
        // in one trailer, and nothing of the refused one is in it.
        let finish = writer.finish().expect("the writer is still open");
        assert!(finish.trailer_record.seal.is_none(), "no seal was written");
        let file = finish.chunks.concat();
        let events = read_back(&file).expect("and read");
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, crate::Event::Trailer { .. }))
                .count(),
            1,
            "one trailer, the one that fits"
        );
    }

    #[test]
    fn the_largest_coll_record_the_budget_admits_is_written_and_read_and_one_more_head_is_not() {
        let most = largest(
            &coll_of(1).encode().expect("encodes"),
            &coll_of(2).encode().expect("encodes"),
        );
        assert!(most > 250_000, "only {most} heads fit");

        let file =
            archive(&small_header(), &[coll_of(most)]).expect("the largest coll record is written");
        let events = read_back(&file).expect("and read");
        assert!(events.iter().any(|event| matches!(
            event,
            crate::Event::Record(Record::Coll(coll)) if coll.heads.len() == most
        )));

        let over = coll_of(most + 1);
        let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
        writer.header(&small_header()).expect("header");
        assert!(matches!(
            writer.record(&over),
            Err(Error::RecordTooLarge { .. })
        ));
        assert!(matches!(
            Record::decode(&over.encode().expect("encodes"), crate::RecordKind::Coll),
            Err(Error::RecordTooLarge { .. })
        ));
    }
}
