//! CIDs and digests as CBOR byte strings, the shape records hold them in.

use cid::Cid;
use serde::{
    de::{Error as _, SeqAccess, Visitor},
    Deserialize, Deserializer, Serialize, Serializer,
};

/// A byte string that is not exactly one CID.
#[derive(Debug, thiserror::Error)]
enum CidByteString {
    /// The bytes are not a CID the `cid` crate reads.
    #[error("CID byte string does not parse: {0}")]
    NotACid(#[from] cid::Error),
    /// A CID, then bytes that are not part of it.
    #[error("CID byte string holds trailing bytes after its CID")]
    TrailingBytes,
}

/// The one CID `bytes` holds, refusing bytes after it.
///
/// `Cid::try_from` reads a CID's prefix and ignores whatever follows, so a
/// record could name one CID and carry another's tail. Reading from a slice
/// leaves the bytes after the CID behind, and any of them is refused.
fn parse(bytes: &[u8]) -> std::result::Result<Cid, CidByteString> {
    let mut rest = bytes;
    let cid = Cid::read_bytes(&mut rest)?;
    if !rest.is_empty() {
        return Err(CidByteString::TrailingBytes);
    }
    Ok(cid)
}

/// One CID as a byte string.
pub mod one {
    use super::*;

    pub fn serialize<S>(cid: &Cid, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serde_bytes::Bytes::new(&cid.to_bytes()).serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> std::result::Result<Cid, D::Error>
    where
        D: Deserializer<'de>,
    {
        let bytes = serde_bytes::ByteBuf::deserialize(deserializer)?;
        parse(bytes.as_ref()).map_err(D::Error::custom)
    }
}

/// A list of CIDs, each a byte string.
pub mod list {
    use super::*;
    use serde::ser::SerializeSeq;

    pub fn serialize<S>(cids: &[Cid], serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut seq = serializer.serialize_seq(Some(cids.len()))?;
        for cid in cids {
            seq.serialize_element(serde_bytes::Bytes::new(&cid.to_bytes()))?;
        }
        seq.end()
    }

    /// The most CIDs whose room is reserved up front.
    ///
    /// The list's declared length is untrusted: a section can name millions of
    /// entries, so reserving them all before reading one would allocate far more
    /// than the bytes that make it. The vector grows with the entries actually
    /// read instead, and each is checked as it arrives.
    const RESERVED: usize = 1024;

    pub fn deserialize<'de, D>(deserializer: D) -> std::result::Result<Vec<Cid>, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct Cids;

        impl<'de> Visitor<'de> for Cids {
            type Value = Vec<Cid>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a list of CIDs")
            }

            fn visit_seq<A>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut cids = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(RESERVED));
                // Each entry is parsed as it is read: the first one that is not
                // a CID ends the list, so the rest are never collected.
                while let Some(bytes) = seq.next_element::<serde_bytes::ByteBuf>()? {
                    cids.push(parse(bytes.as_ref()).map_err(A::Error::custom)?);
                }
                Ok(cids)
            }
        }

        deserializer.deserialize_seq(Cids)
    }
}

/// A CID that may be absent, as a byte string when present: the field skips
/// serializing `None` and is read as absent where its key is, so the value
/// read here is always present, and a `null` is refused.
pub mod optional {
    use super::*;

    pub fn serialize<S>(cid: &Option<Cid>, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match cid {
            Some(cid) => super::one::serialize(cid, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> std::result::Result<Option<Cid>, D::Error>
    where
        D: Deserializer<'de>,
    {
        super::one::deserialize(deserializer).map(Some)
    }
}

/// A 32-byte digest as a byte string.
pub mod digest {
    use super::*;

    pub fn serialize<S>(digest: &[u8; 32], serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serde_bytes::Bytes::new(digest).serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> std::result::Result<[u8; 32], D::Error>
    where
        D: Deserializer<'de>,
    {
        let bytes = serde_bytes::ByteBuf::deserialize(deserializer)?;
        bytes
            .as_ref()
            .try_into()
            .map_err(|_| D::Error::custom("digest is not 32 bytes"))
    }
}
