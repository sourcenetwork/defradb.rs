//! A sans-IO codec for backup archives: a zstd-framed CARv1 stream.
//!
//! The caller pushes bytes in and pulls bytes out. The codec owns no runtime, no
//! thread, no lock and no database knowledge, so a thread-per-core worker, an
//! HTTP body and a wasm client can all drive it.
//!
//! Memory is bounded by the caller's discipline. A writer holds about one frame
//! plus one section, plus the seek table's entries, one eight-byte
//! `SeekTableEntry` a frame, and the encoded table `finish` returns: those two
//! grow with the archive, not with a frame. A reader holds one frame's compressed
//! input, the frame it is decompressing, the sections that frame yields, the
//! events waiting to be taken and the seek table once it is read; a reader's
//! `feed` therefore refuses input past that bound
//! ([`Error::InputBackpressure`]), and the caller feeds at most its
//! `input_room` bytes, drains their events, then feeds the next slice. Handing a
//! whole file to a feed in one call is refused once the file holds more
//! compressed bytes than a frame and its seek table.
//!
//! Decoding a record holds no more than one section's bytes: an item can be one
//! byte on the wire — a `null`, an empty string — and tens in memory, so a
//! compact record could otherwise declare far more than the section it came in
//! pays for. Each item of a record is charged 96 bytes, an `Ipld` value's slot,
//! and each string its bytes on top; a record charged more than 32 MiB
//! ([`MAX_SECTION`]) is refused ([`Error::RecordTooLarge`]) before any of it is
//! built, and the writer refuses the same record before writing it, so nothing
//! this crate writes is a record its reader refuses. The largest records a
//! backup holds fit with room to spare: a document with 254,000 heads, or a
//! header naming 289,000 collections of 20 bytes each. Every event the reader
//! holds counts in `ArchiveReader::buffered_len`, and the header the reader keeps
//! counts once, for as long as the reader keeps it, so a decode the reader holds
//! is never memory its own metric cannot see.
//!
//! A file is a CARv1 stream cut between sections into independent zstd frames,
//! followed by a Zstandard seek table. Besides document blocks the stream holds
//! records: DAG-CBOR maps whose `$dbk` key names their kind.
//!
//! zstd is unavailable on wasm32, so the framing layers and the archive's
//! `ArchiveWriter` and `ArchiveReader` are native-only; the section, varint and
//! record layers build everywhere.

mod error;
pub mod record;
pub mod section;
pub mod trailer;
pub mod varint;

#[cfg(not(target_arch = "wasm32"))]
pub mod frames;
#[cfg(not(target_arch = "wasm32"))]
pub use frames::seek_table;
#[cfg(not(target_arch = "wasm32"))]
mod reader;
#[cfg(not(target_arch = "wasm32"))]
mod writer;

/// The most bytes one frame may decompress to, for both a writer and a reader.
pub const MAX_FRAME: usize = 64 << 20;
/// The most bytes one section may hold, for both a writer and a reader.
pub const MAX_SECTION: usize = 32 << 20;

pub use error::{CborError, Error, Result};
pub use record::{
    record_kind, BackupKind, CollRecord, DocRecord, HeaderRecord, Record, RecordKind, StateRecord,
    TrailerRecord, FORMAT_MAJOR, FORMAT_MINOR,
};
pub use section::{
    cid_len, record_cid, verify_block, CarHeader, Section, SectionReader, DAG_CBOR_CODEC, SHA2_256,
    SHA2_256_LEN,
};
pub use trailer::{trailer_cid, TrailerDigest};
pub use varint::{decode as decode_varint, encode_into as encode_varint};

#[cfg(not(target_arch = "wasm32"))]
pub use frames::{
    EntryFingerprint, FrameOffsets, FrameReader, FrameWriter, SeekTable, SeekTableEntry,
};
#[cfg(not(target_arch = "wasm32"))]
pub use reader::{ArchiveReader, Event, ReaderOptions};
#[cfg(not(target_arch = "wasm32"))]
pub use writer::{ArchiveWriter, Finish, WriterOptions};
