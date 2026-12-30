use std::convert::Infallible;

use cid::Cid;

/// A DAG-CBOR failure, keeping the encoder's or decoder's own error.
#[derive(Debug, thiserror::Error)]
pub enum CborError {
    /// A value could not be encoded.
    #[error(transparent)]
    Encode(#[from] serde_ipld_dagcbor::EncodeError<std::collections::TryReserveError>),
    /// Bytes are not the value they should decode to.
    #[error(transparent)]
    Decode(#[from] serde_ipld_dagcbor::DecodeError<Infallible>),
}

/// A failure to write, read or verify a backup archive.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A varint came in written longer than the value it holds.
    #[error("backup varint is not minimal")]
    VarintNotMinimal,
    /// A varint holds a value above `u64`.
    #[error("backup varint overflows u64")]
    VarintOverflow,
    /// A section does not start with a CIDv1.
    #[error("backup section is not a CID")]
    InvalidCid,
    /// A block was handed a CID that is not version 1.
    #[error("backup block CID must be version 1: {0}")]
    NotCidV1(Cid),
    /// A block's bytes do not hash to its CID.
    #[error("backup block does not match its CID: {0}")]
    BlockCidMismatch(Cid),
    /// A section's declared length cannot hold its CID.
    #[error("backup section length {length} is shorter than its CID")]
    SectionShorterThanCid { length: u64 },
    /// A section's declared length exceeds the configured maximum.
    #[error("backup section length {length} exceeds the {max} byte maximum")]
    SectionTooLong { length: u64, max: usize },
    /// The CAR header is not the DAG-CBOR map a backup writes.
    #[error("backup CAR header is invalid: {0}")]
    CarHeader(#[source] CborError),
    /// The CAR header names a version this codec does not read.
    #[error("backup CAR header version {0} is not 1")]
    CarVersion(u64),
    /// A CAR header does not name exactly one root.
    #[error("backup CAR header must name one root")]
    CarRoots,
    /// The first section is not the block the CAR root names.
    #[error("backup header does not match its CAR root")]
    HeaderRootMismatch,
    /// The backup format was not recognized: the file's first bytes are not the
    /// start of a zstd frame this codec accepts (a streamed zstd file without a
    /// content checksum is one it does not), its first section is not a backup
    /// header, or a bound refused the read before the header could be read.
    /// This says the file could not be read as a backup, not that it is not a
    /// valid zstd stream.
    #[error("the file is not a DefraDB backup")]
    NotABackup,
    /// A JSON backup, from an older version or from Go: its first non-whitespace
    /// byte is `{` or `[`, which no backup frame starts with.
    #[error("the file is a JSON backup, which this version no longer imports: convert a Go DefraDB node's store with `defradb-convert <go-root> -o <file.car>` and import the backup it writes")]
    JsonBackup,
    /// A record's bytes do not decode.
    #[error("backup record is not valid DAG-CBOR: {0}")]
    Cbor(#[source] CborError),
    /// A record's `$dbk` or `kind` names no kind this version writes.
    #[error("unknown backup record: {0}")]
    UnknownRecord(String),
    /// A record that names its kind nests deeper than the DAG-CBOR decoder this
    /// codec reads with, so an archive holding one is one this codec refuses: a
    /// reader answers it for a record it reads, and a writer for a state record
    /// it is asked to write, before the archive can exist.
    #[error("backup record nests deeper than the DAG-CBOR decoder's {max}-step recursion budget")]
    RecordTooDeep { max: u32 },
    /// A record's decode would hold more than one record may: a value of a few
    /// bytes can declare millions of items, and each costs its own memory once
    /// decoded.
    ///
    /// Each item is charged 96 bytes, an `Ipld` value's slot, each string its
    /// bytes on top, and each map its B-tree nodes, over a kilobyte for even
    /// one entry; a record charged more than `max`, one section's bytes
    /// (32 MiB), is refused before any of it is built. The writer refuses the
    /// same record before writing it, so a file it wrote never meets this; a
    /// state record it refuses is named by [`Error::StateRecordTooLarge`].
    #[error(
        "backup record of {bytes} bytes decodes to {charge} bytes, more than the {max} bytes one record may hold"
    )]
    RecordTooLarge { bytes: usize, charge: u64, max: u64 },
    /// The writer refused a state record whose decode would hold more than one
    /// record may ([`Error::RecordTooLarge`]'s budget), naming what to shrink.
    ///
    /// `record` names the state record — a collection version by its collection
    /// and version IDs, a lens by the versions it migrates between, a policy or a
    /// relationship by what it is about. `part` is the largest piece of it: an
    /// index's config by the index's name, or a lens's arguments by the lens's
    /// place in the list and its module. `part_charge` is that piece's own
    /// charge, `charge` the whole record's. An index config of about 18,000
    /// small objects already fills the budget, and so does a lens of about
    /// 69,000 arguments or about 32 MiB of argument text.
    #[error(
        "backup state record for {record} decodes to {charge} bytes, more than the {max} bytes one record may hold; its largest part, {part}, decodes to {part_charge}"
    )]
    StateRecordTooLarge {
        record: String,
        part: String,
        part_charge: u64,
        charge: u64,
        max: u64,
    },
    /// The stream holds a backup format version this reader does not know.
    #[error("unsupported backup format version: {0}")]
    UnsupportedVersion(u32),
    /// An `awaited` state record in a file whose header names another format
    /// major than 2, the one such a record is written in: a reader of major 1
    /// alone would read past it and open what it keeps closed.
    #[error("backup state record `awaited` is only written in format major 2, and this file's header names major {0}")]
    AwaitedOutsideItsMajor(u32),
    /// The stream ends before the trailer.
    #[error("backup is truncated: no trailer")]
    Truncated,
    /// A frame does not decompress, or fails its content checksum.
    #[error("backup frame {0} is corrupt")]
    CorruptFrame(usize),
    /// A frame carries no content checksum, so its bytes cannot be trusted.
    #[error("backup frame {0} has no content checksum")]
    FrameChecksumMissing(usize),
    /// A frame decompresses to more bytes than the configured maximum.
    #[error("backup frame {0} is too large")]
    FrameTooLarge(usize),
    /// A frame takes more bytes on the wire than a frame of the configured
    /// maximum can compress to.
    #[error("backup frame {0} takes more bytes on the wire than one frame can")]
    FrameOverWire(usize),
    /// A frame holds no bytes.
    #[error("backup frame {0} is empty")]
    EmptyFrame(usize),
    /// A frame ends inside a section, so a resume from it would start mid-block.
    #[error("backup frame {0} splits a section")]
    FrameSplitsSection(usize),
    /// The trailer's counts or digest do not match the sections before it.
    #[error("backup trailer does not match its contents")]
    TrailerMismatch,
    /// The seal's signer refused to seal the trailer, with its own message.
    #[error("the backup's trailer could not be sealed: {0}")]
    Seal(String),
    /// The file ends without the seek table every backup ends with.
    #[error("backup is truncated: no seek table")]
    MissingSeekTable,
    /// A section follows the trailer record.
    #[error("backup holds a section after its trailer")]
    SectionAfterTrailer,
    /// The stream holds a second header record.
    #[error("backup holds a second header record")]
    SecondHeader,
    /// The seek table is not the standard Zstandard one.
    #[error("backup seek table is invalid: {0}")]
    SeekTable(String),
    /// The seek table does not describe the frames the stream holds.
    #[error("backup seek table does not match its frames")]
    SeekTableMismatch,
    /// The resume frame is past the seek table's frames.
    #[error("backup resume frame {frame} is past the {frames} frames on file")]
    ResumeOutOfRange { frame: usize, frames: usize },
    /// A writer call needs a header written first.
    #[error("backup writer has no header")]
    NoHeader,
    /// The header was written twice.
    #[error("backup writer header was already written")]
    SecondHeaderWrite,
    /// The archive is already finished.
    #[error("backup writer is finished")]
    WriterFinished,
    /// Bytes arrived after the reader was told the file ended.
    #[error("backup reader was told the file ended")]
    FeedAfterEnd,
    /// The reader refused the file earlier and this call repeats that answer, so
    /// nothing is read past a failure or accepted after it.
    #[error("backup reader refused the file: {0}")]
    AfterFailure(String),
    /// A feed would hold more compressed input than the reader's bound.
    #[error("backup reader holds {held} bytes of input, over its {max} byte bound")]
    InputBackpressure { held: usize, max: usize },
    /// The writer refused the archive earlier and this call repeats that answer,
    /// so nothing is written past a failure or accepted after it.
    #[error("backup writer refused the archive: {0}")]
    WriterFailed(String),
    /// The writer's bounds make files a reader with the defaults would refuse.
    #[error(
        "backup writer bounds exceed a reader's: frame target {frame_target} plus section {max_section} plus its length prefix is over the {max} byte frame maximum"
    )]
    WriterBounds {
        frame_target: usize,
        max_section: usize,
        max: usize,
    },
    /// The writer's section bound is over the most a reader accepts.
    #[error("backup writer section maximum {max_section} is over the {max} byte maximum")]
    WriterSectionBounds { max_section: usize, max: usize },
    /// A record is not a block: the writer writes it by its own call.
    #[error("the writer writes the {kind} record itself")]
    WriterOwnsRecord { kind: String },
    /// zstd refused to compress a frame.
    #[error("backup compression failed")]
    Compression(#[source] std::io::Error),
    /// A digest could not become a multihash.
    #[error("backup digest is invalid")]
    Multihash(#[source] cid::multihash::Error),
    /// A CID's bytes could not be written into a buffer.
    #[error("backup CID could not be written")]
    CidWrite(#[from] cid::Error),
}

impl Error {
    /// This refusal's own words, with a reader's or a writer's latch removed.
    ///
    /// A layer that keeps a refusal keeps these, so a refusal raised through two
    /// layers is reported once, not once per wrapper. Only the framing layers
    /// latch, and they are native-only.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn unlatched(&self) -> String {
        match self {
            Error::AfterFailure(message) | Error::WriterFailed(message) => message.clone(),
            other => other.to_string(),
        }
    }
}

pub type Result<Value, Failure = Error> = std::result::Result<Value, Failure>;
