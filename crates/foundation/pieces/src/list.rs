//! The flat list of a value's pieces and the cut it was made with.

use cid::Cid;
use serde::{Deserialize, Serialize};
use serde_bytes::ByteArray;

use crate::cutter::{CutSpec, CutSpecWire, MAX_SIZE_CEILING};
use crate::error::{Error, Result};
use crate::hash::{ListRoot, PieceHash, RAW_CODEC};
use crate::offset::Offsets;
use crate::piece::Piece;

/// The layout version every list states; a change to it is a new version, never an edit.
pub const VERSION: u8 = 1;

/// The hash function a list's piece names are taken with.
const PIECE_HASH: &str = "blake3";

/// One piece as a list holds it: the hash of its bytes and how many there are.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    hash: PieceHash,
    len: u32,
}

impl Entry {
    /// The entry for a piece of `len` bytes hashing to `hash`.
    pub fn new(hash: PieceHash, len: u32) -> Result<Self> {
        if len == 0 || len > MAX_SIZE_CEILING {
            return Err(Error::PieceLength { len });
        }
        Ok(Self { hash, len })
    }

    /// The hash of the piece's bytes.
    pub fn hash(&self) -> PieceHash {
        self.hash
    }

    /// How many bytes the piece holds.
    pub fn len(&self) -> u32 {
        self.len
    }

    /// Whether the piece holds no bytes, which an entry never does.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Entry({}+{})", self.hash, self.len)
    }
}

/// The pieces of one value, in order, and the cut that made them.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct PieceList {
    spec: CutSpec,
    entries: Vec<Entry>,
    offsets: Offsets,
}

impl PieceList {
    /// The list holding no piece, cut the default way.
    pub fn empty() -> Self {
        Self::default()
    }

    /// The list holding no piece of a value cut to `spec`.
    pub fn with_spec(spec: CutSpec) -> Self {
        Self {
            spec,
            entries: Vec::new(),
            offsets: Offsets::default(),
        }
    }

    /// The list of `pieces`, in the order a cutter emitted them, cut to `spec`.
    /// The spec is required, never defaulted: a list that names a cut it was not
    /// made with sends a re-cut down a different cut than the one that made it.
    pub fn from_pieces<'a, I>(spec: CutSpec, pieces: I) -> Result<Self>
    where
        I: IntoIterator<Item = &'a Piece>,
    {
        let mut builder = PieceListBuilder::with_spec(spec);
        builder.push_all(pieces)?;
        Ok(builder.build())
    }

    /// The cut this list was made with, which is how the value is cut again.
    pub fn spec(&self) -> &CutSpec {
        &self.spec
    }

    /// Appends one piece: its hash and its length.
    pub fn push(&mut self, hash: PieceHash, len: u32) -> Result<()> {
        let entry = Entry::new(hash, len)?;
        self.entries.push(entry);
        self.offsets.push(len);
        Ok(())
    }

    /// The pieces, in order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// How many pieces the value has.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the value has no piece, which is to say no bytes.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// How many bytes the pieces hold together: the value's length.
    pub fn total_len(&self) -> u64 {
        self.offsets.total()
    }

    /// The piece a byte at `offset` falls in, and where inside it the byte is.
    pub fn locate(&self, offset: u64) -> Option<(usize, u32)> {
        self.offsets.locate(offset)
    }

    /// The pieces a range of the value covers, with how far into the first and
    /// last one to read: `pieces[from..=to]`, `skip` bytes into the first, kept
    /// up to `keep` of the last — so a one-piece range keeps `skip..keep` of it.
    /// A range that reaches the end keeps all of the last piece.
    pub fn range(&self, offset: u64, len: u64) -> Option<Region> {
        self.offsets.range(offset, len)
    }

    /// The list's bytes, which are the wire format: a change to them is a new [`VERSION`].
    pub fn encode(&self) -> Vec<u8> {
        let wire = Wire::from(self);
        serde_ipld_dagcbor::to_vec(&wire).expect("a list of these types is DAG-CBOR")
    }

    /// Reads a list from its bytes, refusing a layout, piece format or encoding it does not read.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        // A later layout version says so itself: the version is read before the
        // v1 shape is applied, so a v2 list that adds, drops or renames a key is
        // a version refusal rather than an unknown field. Anything this lenient
        // read cannot make sense of is left to the strict read below.
        if let Ok(probe) = serde_ipld_dagcbor::from_slice::<VersionProbe>(bytes) {
            if probe.version != VERSION {
                return Err(Error::UnknownVersion(probe.version));
            }
        }
        let wire = serde_ipld_dagcbor::from_slice::<Wire>(bytes)
            .map_err(|error| Error::Cbor(error.to_string()))?;
        let list = wire.into_list()?;
        if list.encode() != bytes {
            return Err(Error::NotCanonical);
        }
        Ok(list)
    }

    /// The BLAKE3 hash of the list's bytes: the list's root, pinning the cut as well as the pieces.
    pub fn root(&self) -> ListRoot {
        ListRoot::of(&self.encode())
    }

    /// The root as a peer names it: DAG-CBOR codec, so a root and a piece are never the same CID.
    pub fn root_cid(&self) -> Cid {
        self.root().to_cid()
    }
}

/// The list as DAG-CBOR writes it; the only place the keys are named.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    #[serde(rename = "c")]
    spec: CutSpecWire,
    #[serde(rename = "e")]
    entries: Vec<(ByteArray<32>, u32)>,
    #[serde(rename = "h")]
    hash: String,
    #[serde(rename = "k")]
    codec: u64,
    #[serde(rename = "v")]
    version: u8,
}

/// Enough of a list to read its layout version, whatever else the map holds, so
/// that a version this build does not read is refused as a version.
#[derive(Deserialize)]
struct VersionProbe {
    #[serde(rename = "v")]
    version: u8,
}

impl From<&PieceList> for Wire {
    fn from(list: &PieceList) -> Self {
        Self {
            spec: CutSpecWire::from(&list.spec),
            entries: list
                .entries
                .iter()
                .map(|entry| (ByteArray::new(*entry.hash().as_bytes()), entry.len()))
                .collect(),
            hash: PIECE_HASH.to_string(),
            codec: RAW_CODEC,
            version: VERSION,
        }
    }
}

impl Wire {
    /// The list these bytes state, keeping the spec as it was read.
    fn into_list(self) -> Result<PieceList> {
        if self.version != VERSION {
            return Err(Error::UnknownVersion(self.version));
        }
        if self.hash != PIECE_HASH || self.codec != RAW_CODEC {
            return Err(Error::UnsupportedPieceFormat {
                hash: self.hash,
                codec: self.codec,
            });
        }
        let mut list = PieceList::with_spec(CutSpec::from(self.spec));
        for (hash, len) in self.entries {
            list.push(PieceHash::from_slice(hash.as_slice())?, len)?;
        }
        Ok(list)
    }
}

impl std::fmt::Debug for PieceList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PieceList({} pieces, {} bytes)",
            self.len(),
            self.total_len()
        )
    }
}

/// Builds a list from the pieces a cutter emits, one at a time. The cut is
/// required, never defaulted: a builder that defaulted it would collect pieces
/// of a cut it does not name.
#[derive(Clone)]
pub struct PieceListBuilder {
    list: PieceList,
}

impl PieceListBuilder {
    /// A builder with no piece yet, cut to `spec`.
    pub fn with_spec(spec: CutSpec) -> Self {
        Self {
            list: PieceList::with_spec(spec),
        }
    }

    /// Appends `piece`, which must follow the last one the cutter emitted. A
    /// list is the value's pieces in order, so a piece that does not is the
    /// caller's bug and not a list to send.
    pub fn push(&mut self, piece: &Piece) -> Result<()> {
        if piece.index() != self.list.len() as u64 {
            return Err(Error::PieceOrder {
                index: piece.index(),
            });
        }
        self.list.push(piece.hash(), piece.len())
    }

    /// Appends every piece of `pieces`, in order.
    pub fn push_all<'a, I>(&mut self, pieces: I) -> Result<()>
    where
        I: IntoIterator<Item = &'a Piece>,
    {
        for piece in pieces {
            self.push(piece)?;
        }
        Ok(())
    }

    /// How many pieces have been appended so far.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether no piece has been appended yet.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The list of the pieces appended so far.
    pub fn build(&self) -> PieceList {
        self.list.clone()
    }
}

/// The pieces a byte range of a value lies in, and how much of the first and
/// last piece the range keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// The first piece the range covers.
    pub from: usize,
    /// The last piece the range covers, inclusive.
    pub to: usize,
    /// How many bytes of the first piece the range skips.
    pub skip: u32,
    /// How far into the last piece the range reaches, so a one-piece range
    /// keeps `skip..keep` of it and a longer one keeps its head `0..keep`.
    pub keep: u32,
}
