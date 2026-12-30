//! The header: the first record of every backup.

use cid::Cid;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::record::{cid_bytes, decode_record, encode_record, HeaderTag, Tagged};

/// The format version this codec writes a file with no `awaited` state record
/// in.
pub const FORMAT_MAJOR: u32 = 1;
/// The format version this codec writes a file holding an `awaited` state
/// record in: the same format, with that kind. A reader of major 1 alone
/// refuses such a file at its header, before it applies anything, so it never
/// restores what the record keeps closed without it.
pub const FORMAT_MAJOR_AWAITED: u32 = 2;
/// The format's minor version: a reader accepts any minor of its major.
pub const FORMAT_MINOR: u32 = 0;

/// Whether this codec reads and writes the format major `major`.
pub fn known_major(major: u32) -> bool {
    major == FORMAT_MAJOR || major == FORMAT_MAJOR_AWAITED
}

/// What a backup holds against the node it was taken from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackupKind {
    /// Every block the chosen collections hold.
    Full,
    /// Only the blocks no backup of the parent chain holds.
    Incremental,
}

/// The backup header: version, kind, creation time and what it covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderRecord {
    #[serde(rename = "$dbk")]
    dbk: Tagged<HeaderTag>,
    /// The format's major version; a reader refuses one it does not know.
    pub major: u32,
    /// The format's minor version.
    pub minor: u32,
    /// Whether this backup is full or incremental.
    pub kind: BackupKind,
    /// Unix milliseconds the backup was taken at.
    pub created: u64,
    /// The collections chosen, empty when every collection is held.
    pub collections: Vec<String>,
    /// The peer ID of the node that made the backup.
    pub node: String,
    /// The parent chain's trailer CIDs, full backup first.
    #[serde(with = "cid_bytes::list")]
    pub parents: Vec<Cid>,
}

/// The `major` a header record's bytes name, read alone.
///
/// A header of a major this codec does not read may have another shape, so the
/// version is read before the rest of the record. The field is found by scanning
/// the map's bytes and only its value is decoded, so a value of any depth beside
/// it costs the decoder nothing: an extension a later major allows may nest past
/// the budget this version's decoder has, and the version is still what the
/// caller must hear.
///
/// Only a block this function establishes to be a header has a version: bytes
/// naming no `header` kind are [`Error::NotABackup`], however they spell
/// `major`, so a foreign block holding one can never be answered a version.
pub fn read_major(bytes: &[u8]) -> Result<u32> {
    if let Some(major) = scan_major(bytes) {
        return Ok(major);
    }
    // No version the scan can name, and the fields are what says why: bytes
    // naming another kind, or none, are not a backup's.
    let fields = crate::record::kind::read_fields(bytes)?;
    if fields.kind != Some(crate::record::kind::Kind::Known(crate::record::HEADER)) {
        return Err(Error::NotABackup);
    }
    // A header whose `major` the scan cannot name: the full decode says why.
    let probe: MajorProbe = decode_record(bytes)?;
    Ok(probe.major)
}

/// The `major` a header's bytes name, from the map's own keys alone, or `None`
/// where the bytes are no header or name no `major`.
///
/// The kind is read first, by the same scan: a version means something only for
/// a block that names itself a header, and a foreign block holding a `major`
/// field is another file's rather than a backup of a version this codec does not
/// read.
///
/// Cheaper than [`read_major`] in what it refuses: bytes that name no version
/// answer `None` rather than an error, so a caller can weigh the version before
/// deciding the bytes are not a backup at all.
pub fn scan_major(bytes: &[u8]) -> Option<u32> {
    let fields = fields(bytes)?;
    if !fields.is_header() {
        return None;
    }
    decode_record(fields.major?).ok()
}

#[derive(Deserialize)]
struct MajorProbe {
    major: u32,
}

/// The values the header's own keys name, as the bytes after each one's head.
struct Fields<'a> {
    /// The `$dbk` value's bytes.
    kind: Option<&'a [u8]>,
    /// The `major` value's bytes.
    major: Option<&'a [u8]>,
}

impl Fields<'_> {
    /// Whether the kind the map names is this codec's header.
    fn is_header(&self) -> bool {
        let Some(kind) = self.kind else {
            return false;
        };
        match crate::record::kind::head(kind) {
            // A text string, exactly `header`: a byte string or a longer text is
            // another kind's.
            Some((3, len, text)) if len == HEADER_LEN as u64 => {
                text.get(..HEADER_LEN) == Some(crate::record::HEADER.as_bytes())
            }
            _ => false,
        }
    }
}

const HEADER_LEN: usize = crate::record::HEADER.len();

/// The `$dbk` and `major` values in a definite-length map, found by scanning the
/// map without decoding any value.
///
/// The scan steps over each value, so it spends none of the decoder's budget: a
/// deeply nested extension beside the version is passed over, and the version is
/// still read.
fn fields(bytes: &[u8]) -> Option<Fields<'_>> {
    let (major, len, mut rest) = crate::record::kind::head(bytes)?;
    if major != 5 {
        return None;
    }
    let mut found = Fields {
        kind: None,
        major: None,
    };
    for _ in 0..len {
        let (key_major, key_len, after_head) = crate::record::kind::head(rest)?;
        if key_major != 3 {
            rest = crate::record::kind::skip(rest)?;
            rest = crate::record::kind::skip(rest)?;
            continue;
        }
        let key_len = usize::try_from(key_len).ok()?;
        let (key, after_key) = after_head.split_at_checked(key_len)?;
        let after_value = crate::record::kind::skip(after_key)?;
        let value = &after_key[..after_key.len() - after_value.len()];
        if key == crate::record::KIND_KEY.as_bytes() {
            found.kind = Some(value);
        } else if key == b"major" {
            found.major = Some(value);
        }
        rest = after_value;
    }
    Some(found)
}

impl HeaderRecord {
    /// A header at the format version this codec writes.
    pub fn new(
        kind: BackupKind,
        created: u64,
        collections: Vec<String>,
        node: String,
        parents: Vec<Cid>,
    ) -> Self {
        Self {
            dbk: Tagged::new(),
            major: FORMAT_MAJOR,
            minor: FORMAT_MINOR,
            kind,
            created,
            collections,
            node,
            parents,
        }
    }

    /// The header of a file that holds an `awaited` state record
    /// ([`FORMAT_MAJOR_AWAITED`]).
    pub fn with_awaited(mut self) -> Self {
        self.major = FORMAT_MAJOR_AWAITED;
        self
    }

    /// The header's DAG-CBOR bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        encode_record(self)
    }

    /// Decodes a whole header's bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        decode_record(bytes)
    }
}
