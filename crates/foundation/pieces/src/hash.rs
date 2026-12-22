//! The hash that addresses a piece, and the CID it wears outside the node.

use std::fmt;

use cid::Cid;
use multihash::Multihash;

use crate::error::{Error, Result};

/// The codec of a piece CID: raw bytes, the piece with no encoding around it.
pub const RAW_CODEC: u64 = 0x55;

/// The codec of a piece-list root's CID: DAG-CBOR, because that is what a list's bytes are.
pub const LIST_CODEC: u64 = 0x71;

/// The multihash code of BLAKE3's 256-bit digest.
pub const BLAKE3_256: u64 = 0x1e;

/// The BLAKE3 hash of a piece's bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PieceHash([u8; 32]);

impl PieceHash {
    /// The hash of `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        Self(blake3::hash(bytes).into())
    }

    /// A hash read from storage, which is 32 bytes or not a hash at all.
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        let array: [u8; 32] = bytes
            .try_into()
            .map_err(|_| Error::BadHashLength(bytes.len()))?;
        Ok(Self(array))
    }

    /// The 32 bytes themselves.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The CID a peer asks for this piece by: CIDv1, raw codec, BLAKE3-256.
    pub fn to_cid(&self) -> Cid {
        to_cid(&self.0)
    }

    /// The piece hash a CID addresses, refusing any other CID: a peer that
    /// sends one addresses nothing we hold.
    pub fn from_cid(cid: &Cid) -> Result<Self> {
        let hash = digest_from_cid(cid).ok_or_else(|| Error::NotPieceCid(cid.to_string()))?;
        Ok(Self(hash))
    }
}

/// The root of a piece list: the BLAKE3 hash of a list's own bytes. Not a
/// [`PieceHash`], because the CID it wears is the list's codec: a root can never
/// be mistaken for a piece, and a piece never answers with a root's CID.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ListRoot([u8; 32]);

impl ListRoot {
    /// The root of a list whose bytes are `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        Self(blake3::hash(bytes).into())
    }

    /// The 32 bytes themselves.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The CID a peer names the list by: CIDv1, DAG-CBOR codec, BLAKE3-256.
    pub fn to_cid(&self) -> Cid {
        to_cid_with(LIST_CODEC, &self.0)
    }

    /// The list root a CID addresses, refusing any other CID: a piece's CID
    /// names a piece, not a list.
    pub fn from_cid(cid: &Cid) -> Result<Self> {
        let hash = digest_from_cid_with(cid, LIST_CODEC)
            .ok_or_else(|| Error::NotListCid(cid.to_string()))?;
        Ok(Self(hash))
    }
}

impl fmt::Display for ListRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for ListRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ListRoot({self})")
    }
}

/// The CID for a 32-byte BLAKE3 digest: CIDv1, raw codec, BLAKE3-256.
pub(crate) fn to_cid(hash: &[u8; 32]) -> Cid {
    to_cid_with(RAW_CODEC, hash)
}

/// The CID for a 32-byte BLAKE3 digest under `codec`, which is how a root and a piece differ.
pub(crate) fn to_cid_with(codec: u64, hash: &[u8; 32]) -> Cid {
    let digest = Multihash::wrap(BLAKE3_256, hash).expect("a 32-byte digest is a multihash");
    Cid::new_v1(codec, digest)
}

/// The digest a CID addresses, or none: a CID of another codec, multihash or
/// width addresses nothing this crate holds.
pub(crate) fn digest_from_cid(cid: &Cid) -> Option<[u8; 32]> {
    digest_from_cid_with(cid, RAW_CODEC)
}

/// The digest a CID addresses when its codec is `codec`, or none: a CID of
/// another codec, multihash or width addresses nothing this crate holds.
pub(crate) fn digest_from_cid_with(cid: &Cid, codec: u64) -> Option<[u8; 32]> {
    let digest = cid.hash();
    if cid.codec() != codec || digest.code() != BLAKE3_256 {
        return None;
    }
    digest.digest().try_into().ok()
}

impl fmt::Display for PieceHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for PieceHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PieceHash({self})")
    }
}
