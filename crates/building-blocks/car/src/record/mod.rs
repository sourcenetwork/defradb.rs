//! The backup records: DAG-CBOR maps whose `$dbk` key names their kind.
//!
//! Each record is a block of the CAR, so its CID is CIDv1 DAG-CBOR SHA2-256
//! over its bytes. Records hold CIDs as byte strings, never as tag-42 links, so
//! writing a record never drags in the blocks it names.
//!
//! One concept per file: `header`, `doc`, `coll`, `state`, `trailer`, `kind`
//! and the `tag` strings they are labelled with.

use serde::Serialize;

use crate::error::{CborError, Error, Result};
use crate::record::kind::read_fields;

pub(crate) mod budget;
mod cid_bytes;
mod coll;
mod doc;
mod header;
pub mod kind;
mod state;
mod tag;
mod trailer;

pub use coll::CollRecord;
pub use doc::DocRecord;
pub use header::{
    known_major, read_major, scan_major, BackupKind, HeaderRecord, FORMAT_MAJOR,
    FORMAT_MAJOR_AWAITED, FORMAT_MINOR,
};
pub use state::{
    AwaitedState, CollectionSetRef, FieldTarget, IndexDef, IndexField, IndexKind, LensRef,
    LensState, PolicyRef, PolicyState, RelationField, RelationshipState, StateRecord,
    UncarriedField, VersionState,
};
pub use tag::{
    AwaitedTag, CollTag, DocTag, HeaderTag, LensTag, PolicyTag, RelationshipTag, StateTag, Tagged,
    TrailerTag, VersionTag,
};
pub use trailer::TrailerRecord;

/// The key that names a record's kind.
pub const KIND_KEY: &str = "$dbk";

/// The `$dbk` value of the header record.
pub const HEADER: &str = HeaderTag::VALUE;
/// The `$dbk` value of a document entry.
pub const DOC: &str = DocTag::VALUE;
/// The `$dbk` value of a collection entry.
pub const COLL: &str = CollTag::VALUE;
/// The `$dbk` value of a state record.
pub const STATE: &str = StateTag::VALUE;
/// The `$dbk` value of the trailer.
pub const TRAILER: &str = TrailerTag::VALUE;

/// A record's `$dbk` value, as far as [`record_kind`] settles it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind {
    Header,
    Doc,
    Coll,
    State,
    Trailer,
}

impl RecordKind {
    /// The `$dbk` string this kind is written with.
    pub fn as_str(&self) -> &'static str {
        match self {
            RecordKind::Header => HEADER,
            RecordKind::Doc => DOC,
            RecordKind::Coll => COLL,
            RecordKind::State => STATE,
            RecordKind::Trailer => TRAILER,
        }
    }

    /// The kind a `$dbk` value names, if this version reads it.
    pub fn of(kind: &kind::Kind) -> Option<Self> {
        match kind {
            kind::Kind::Known(HEADER) => Some(RecordKind::Header),
            kind::Kind::Known(DOC) => Some(RecordKind::Doc),
            kind::Kind::Known(COLL) => Some(RecordKind::Coll),
            kind::Kind::Known(STATE) => Some(RecordKind::State),
            kind::Kind::Known(TRAILER) => Some(RecordKind::Trailer),
            kind::Kind::Known(_) => None,
            kind::Kind::Unknown(_) => None,
        }
    }
}

/// The kind a block's bytes name, `Ok(None)` for a block without a `$dbk`.
///
/// A `$dbk` this version does not know is [`kind::Kind::Unknown`]: whether that
/// is an error or an event for a newer minor is the reader's call.
pub fn record_kind(bytes: &[u8]) -> Result<Option<kind::Kind>> {
    Ok(read_fields(bytes)?.kind)
}

/// One record of a backup.
///
/// A version's state record is the largest variant and the one a file holds
/// most of; boxing it would allocate once per version for the size the format
/// gives it, as [`StateRecord`] does not box its own largest.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    /// The file's first record: the format version and what it holds.
    Header(HeaderRecord),
    /// A document's genesis CID, collection and heads.
    Doc(DocRecord),
    /// A `@branchable` collection's heads.
    Coll(CollRecord),
    /// A collection version, policy, relationship or lens configuration.
    State(StateRecord),
    /// The file's last record: its counts and digest.
    Trailer(TrailerRecord),
}

impl Record {
    /// The kind of this record.
    pub fn kind(&self) -> RecordKind {
        match self {
            Record::Header(_) => RecordKind::Header,
            Record::Doc(_) => RecordKind::Doc,
            Record::Coll(_) => RecordKind::Coll,
            Record::State(_) => RecordKind::State,
            Record::Trailer(_) => RecordKind::Trailer,
        }
    }

    /// The record's DAG-CBOR bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        match self {
            Record::Header(record) => record.encode(),
            Record::Doc(record) => record.encode(),
            Record::Coll(record) => record.encode(),
            Record::State(record) => record.encode(),
            Record::Trailer(record) => record.encode(),
        }
    }

    /// Decodes a record's bytes of a kind already known.
    pub fn decode(bytes: &[u8], kind: RecordKind) -> Result<Self> {
        let record = match kind {
            RecordKind::Header => Record::Header(HeaderRecord::decode(bytes)?),
            RecordKind::Doc => Record::Doc(DocRecord::decode(bytes)?),
            RecordKind::Coll => Record::Coll(CollRecord::decode(bytes)?),
            RecordKind::State => {
                let fields = read_fields(bytes)?;
                let kind = fields
                    .subkind
                    .ok_or_else(|| Error::UnknownRecord(String::from("state")))?;
                Record::State(StateRecord::decode(bytes, &kind)?)
            }
            RecordKind::Trailer => Record::Trailer(TrailerRecord::decode(bytes)?),
        };
        Ok(record)
    }
}

pub(crate) fn encode_record<T>(record: &T) -> Result<Vec<u8>>
where
    T: Serialize,
{
    serde_ipld_dagcbor::to_vec(record).map_err(|error| Error::Cbor(CborError::Encode(error)))
}

/// Decodes one record's bytes, refusing bytes whose decode must hold more than
/// one record may.
///
/// Every record this crate reads comes through here, so the bound is one place:
/// a record of a few bytes can declare millions of items — a `null` is one byte
/// on the wire and an `Ipld` value is tens in memory — and decoding it whole
/// would hold far more than the section it came in. The walk costs the bytes
/// once and nothing more.
///
/// The bytes are checked against their CID before this, so a record that reaches
/// here is one a writer shaped; the count is the reader's own, since a foreign
/// file can hold any bytes. The writer applies the same check before it writes a
/// record, so a record it wrote is never refused here.
pub(crate) fn decode_record<T>(bytes: &[u8]) -> Result<T>
where
    T: serde::de::DeserializeOwned,
{
    budget::check(bytes)?;
    serde_ipld_dagcbor::from_slice(bytes).map_err(|error| Error::Cbor(CborError::Decode(error)))
}
