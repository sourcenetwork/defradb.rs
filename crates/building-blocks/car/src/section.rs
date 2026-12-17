//! CARv1 sections: the header, then one length-prefixed section per block.
//!
//! A section is `varint(len) ++ CID ++ payload`; nothing separates one section
//! from the next, so the reader walks the stream from the front. A stream that
//! ends inside a section is refused, and a clean end is only reported at a
//! section boundary. A CID says its own length, so the split between a section's
//! CID and its payload never needs an index.

use cid::multihash::Multihash;
use cid::{Cid, Version};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{CborError, Error, Result};
use crate::varint;

/// The multicodec of a backup block's payload.
pub const DAG_CBOR_CODEC: u64 = 0x71;
/// The multihash code of SHA2-256.
pub const SHA2_256: u64 = 0x12;
/// The digest length of SHA2-256.
pub const SHA2_256_LEN: usize = 32;
/// The longest digest a multihash this codec reads may hold.
const MAX_DIGEST_LEN: usize = 64;

/// The CAR header: the version and the roots, as DAG-CBOR `{version, roots}`.
///
/// The roots are written as tag-42 links, the shape go-car reads. A backup names
/// exactly one, so that is all a header holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarHeader {
    root: Cid,
}

#[derive(Serialize)]
struct CarHeaderOut<'a> {
    version: u64,
    roots: &'a [Cid],
}

#[derive(Deserialize)]
struct CarHeaderIn {
    version: u64,
    roots: Roots,
}

/// A CAR header's `roots`, read one at a time: the first is kept, the rest only
/// counted.
///
/// A foreign header can repeat a valid root until its section is full, and
/// collecting them before counting would hold a `Cid` apiece, several times the
/// bytes that name them. Counting as they are read keeps one.
struct Roots {
    first: Option<Cid>,
    count: u64,
}

impl<'de> Deserialize<'de> for Roots {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct RootsVisitor;

        impl<'de> serde::de::Visitor<'de> for RootsVisitor {
            type Value = Roots;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a list of root CIDs")
            }

            fn visit_seq<A>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut roots = Roots {
                    first: None,
                    count: 0,
                };
                while let Some(root) = seq.next_element::<Cid>()? {
                    roots.first.get_or_insert(root);
                    roots.count += 1;
                }
                Ok(roots)
            }
        }

        deserializer.deserialize_seq(RootsVisitor)
    }
}

impl CarHeader {
    /// The CAR version this codec writes.
    pub const VERSION: u64 = 1;

    /// A header naming one root.
    pub fn new(root: Cid) -> Self {
        Self { root }
    }

    /// The roots the file names: the one a backup's header holds.
    pub fn roots(&self) -> &[Cid] {
        std::slice::from_ref(&self.root)
    }

    /// The single root, which is the header record's CID.
    pub fn root(&self) -> Result<Cid> {
        Ok(self.root)
    }

    /// The header's DAG-CBOR bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let wire = CarHeaderOut {
            version: Self::VERSION,
            roots: self.roots(),
        };
        serde_ipld_dagcbor::to_vec(&wire)
            .map_err(|error| Error::CarHeader(CborError::Encode(error)))
    }

    /// Decodes a whole header's DAG-CBOR bytes, refusing any count of roots but
    /// one ([`Error::CarRoots`]).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let wire: CarHeaderIn = serde_ipld_dagcbor::from_slice(bytes)
            .map_err(|error| Error::CarHeader(CborError::Decode(error)))?;
        if wire.version != Self::VERSION {
            return Err(Error::CarVersion(wire.version));
        }
        match wire.roots {
            Roots {
                first: Some(root),
                count: 1,
            } => Ok(Self { root }),
            _ => Err(Error::CarRoots),
        }
    }
}

/// One block of a CAR stream: its CID and its payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub cid: Cid,
    pub data: Vec<u8>,
}

/// The CIDv1 DAG-CBOR SHA2-256 CID of `bytes`.
pub fn record_cid(bytes: &[u8]) -> Result<Cid> {
    let digest = Sha256::digest(bytes);
    let hash = Multihash::wrap(SHA2_256, &digest).map_err(Error::Multihash)?;
    Ok(Cid::new_v1(DAG_CBOR_CODEC, hash))
}

/// True when a CID is the shape every backup block has: version 1, DAG-CBOR,
/// SHA2-256.
///
/// The reader is the only user, and it is native-only, so the wasm build has no
/// use for this.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn record_cid_is(cid: &Cid) -> bool {
    cid.version() == Version::V1
        && cid.codec() == DAG_CBOR_CODEC
        && cid.hash().code() == SHA2_256
        && cid.hash().size() as usize == SHA2_256_LEN
}

/// Refuses a block whose bytes do not hash to its CID.
pub fn verify_block(cid: &Cid, bytes: &[u8]) -> Result<()> {
    if cid.version() != Version::V1 {
        return Err(Error::NotCidV1(*cid));
    }
    if *cid != record_cid(bytes)? {
        return Err(Error::BlockCidMismatch(*cid));
    }
    Ok(())
}

/// The length of the CIDv1 at the front of `bytes`.
///
/// `Ok(None)` means the bytes hold only the start of a CID and more are needed.
/// A CID this codec never writes — version 0, a bad varint, a digest over 64
/// bytes — is [`Error::InvalidCid`], whether or not the rest arrived.
pub fn cid_len(bytes: &[u8]) -> Result<Option<usize>> {
    let mut rest = bytes;
    let mut read = 0;
    let field = |rest: &mut &[u8], read: &mut usize| -> Result<Option<u64>> {
        match varint::decode(rest).map_err(|_| Error::InvalidCid)? {
            Some((value, after)) => {
                *read += rest.len() - after.len();
                *rest = after;
                Ok(Some(value))
            }
            None => Ok(None),
        }
    };
    let Some(version) = field(&mut rest, &mut read)? else {
        return Ok(None);
    };
    if version != 1 {
        return Err(Error::InvalidCid);
    }
    let Some(_codec) = field(&mut rest, &mut read)? else {
        return Ok(None);
    };
    let Some(_hash) = field(&mut rest, &mut read)? else {
        return Ok(None);
    };
    let Some(digest_len) = field(&mut rest, &mut read)? else {
        return Ok(None);
    };
    let digest_len = usize::try_from(digest_len).map_err(|_| Error::InvalidCid)?;
    if digest_len > MAX_DIGEST_LEN {
        return Err(Error::InvalidCid);
    }
    if digest_len > rest.len() {
        return Ok(None);
    }
    Ok(Some(read + digest_len))
}

/// The CID at the front of a complete section's bytes, and its length.
///
/// `Ok(None)` means the section ends inside its own CID.
pub(crate) fn cid_at(bytes: &[u8]) -> Result<Option<(Cid, usize)>> {
    let Some(len) = cid_len(bytes)? else {
        return Ok(None);
    };
    let cid = Cid::try_from(&bytes[..len]).map_err(|_| Error::InvalidCid)?;
    Ok(Some((cid, len)))
}

/// A length-prefixed item off the front of the stream: its bytes, and how many
/// stream bytes it takes with its length prefix.
#[derive(Debug)]
struct Item<'a> {
    body: &'a [u8],
    whole: usize,
}

/// Splits the CAR byte stream into its length-prefixed items as bytes arrive.
#[derive(Debug)]
pub struct SectionReader {
    buf: Vec<u8>,
    read: usize,
    max_section: usize,
    header_taken: bool,
}

impl SectionReader {
    /// A reader that refuses a section longer than `max_section` bytes.
    pub fn new(max_section: usize) -> Self {
        Self {
            buf: Vec::new(),
            read: 0,
            max_section,
            header_taken: false,
        }
    }

    /// Adds bytes to the end of the stream.
    ///
    /// A stream handed over while nothing is buffered is moved in, not copied;
    /// otherwise the bytes are appended.
    pub fn push(&mut self, mut bytes: Vec<u8>) {
        if self.is_empty() {
            // Every byte pushed before was returned, so the buffer is free: the
            // new frame becomes it, without a copy.
            self.buf = std::mem::take(&mut bytes);
            self.read = 0;
            return;
        }
        if self.read > 0 {
            self.buf.drain(..self.read);
            self.read = 0;
        }
        self.buf.append(&mut bytes);
    }

    /// Releases the buffer once every pushed byte was returned.
    pub fn release(&mut self) {
        if self.is_empty() {
            self.buf = Vec::new();
            self.read = 0;
        }
    }

    /// The bytes the buffer can hold without growing, returned or not.
    pub fn capacity(&self) -> usize {
        self.buf.capacity()
    }

    /// The bytes buffered but not yet returned.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.read
    }

    /// True when every pushed byte has been returned.
    pub fn is_empty(&self) -> bool {
        self.buffered() == 0
    }

    /// True once the header has been returned.
    pub fn header_taken(&self) -> bool {
        self.header_taken
    }

    /// The CAR header's bytes, off the front of the stream.
    pub fn take_header(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(item) = self.next_item()? else {
            return Ok(None);
        };
        let header = item.body.to_vec();
        self.read += item.whole;
        self.header_taken = true;
        Ok(Some(header))
    }

    /// The next complete section, or `None` until the rest of it arrives.
    pub fn next_section(&mut self) -> Result<Option<Section>> {
        let Some(item) = self.next_item()? else {
            return Ok(None);
        };
        let Some((cid, cid_end)) = cid_at(item.body)? else {
            return Err(Error::SectionShorterThanCid {
                length: item.body.len() as u64,
            });
        };
        let data = item.body[cid_end..].to_vec();
        self.read += item.whole;
        Ok(Some(Section { cid, data }))
    }

    /// The next length-prefixed item in the buffer, if all of it has arrived.
    fn next_item(&self) -> Result<Option<Item<'_>>> {
        let bytes = &self.buf[self.read..];
        let Some((len, after)) = varint::decode(bytes)? else {
            return Ok(None);
        };
        if len > self.max_section as u64 {
            return Err(Error::SectionTooLong {
                length: len,
                max: self.max_section,
            });
        }
        let len = usize::try_from(len).map_err(|_| Error::SectionTooLong {
            length: u64::MAX,
            max: self.max_section,
        })?;
        if after.len() < len {
            return Ok(None);
        }
        Ok(Some(Item {
            body: &after[..len],
            whole: (bytes.len() - after.len()) + len,
        }))
    }
}
