//! The identity of a whole value: the BLAKE3 hash of every byte it holds, and
//! how many bytes those are, whatever the cut made of them.

use std::fmt;

use cid::Cid;

use crate::error::{Error, Result};
use crate::hash;

/// What a value is, independent of how it was cut: a list root names a cut, a
/// value id names the bytes, so every cut of them has this one id.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ValueId {
    hash: [u8; 32],
    size: u64,
}

/// Works out the id of a value whose bytes arrive in parts.
#[derive(Default)]
pub struct ValueHasher {
    hasher: blake3::Hasher,
    size: u64,
}

impl ValueHasher {
    pub fn update(&mut self, bytes: &[u8]) {
        self.hasher.update(bytes);
        self.size += bytes.len() as u64;
    }

    /// How many bytes were added so far.
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn finish(&self) -> ValueId {
        ValueId::new(self.hasher.finalize(), self.size)
    }
}

impl ValueId {
    /// The id of `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        Self::new(blake3::hash(bytes), bytes.len() as u64)
    }

    /// The id a finished hash and a counted length name, which is what a writer
    /// holds when its value is whole.
    pub(crate) fn new(hash: blake3::Hash, size: u64) -> Self {
        Self {
            hash: hash.into(),
            size,
        }
    }

    /// The 32 bytes of the value's BLAKE3 hash.
    pub fn hash(&self) -> &[u8; 32] {
        &self.hash
    }

    /// How many bytes the value holds.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// True only for the value of no bytes.
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// The CID a peer names this value by: CIDv1, raw codec, BLAKE3-256.
    ///
    /// A CID carries the hash alone, so it does not carry the length.
    pub fn to_cid(&self) -> Cid {
        hash::to_cid(&self.hash)
    }

    /// The value id a CID names, of the `size` bytes the caller read.
    pub fn from_cid(cid: &Cid, size: u64) -> Result<Self> {
        let hash = hash::digest_from_cid(cid).ok_or_else(|| Error::NotValueCid(cid.to_string()))?;
        Ok(Self { hash, size })
    }
}

impl fmt::Display for ValueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.hash
            .iter()
            .try_for_each(|byte| write!(f, "{byte:02x}"))?;
        write!(f, "/{}", self.size)
    }
}

impl fmt::Debug for ValueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ValueId({self})")
    }
}
