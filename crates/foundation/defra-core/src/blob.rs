//! A `Blob` field's value: what bytes it holds, named by a content identity.
//!
//! The identity is [`ValueId`] — the BLAKE3 hash of every byte and their count
//! — so it is the same whether the bytes are stored beside the document or cut
//! into pieces: the cut locates bytes, it does not name them. That is why
//! equality and hashing here use the id alone, and why a document's identity
//! carries `{hash, size}` in place of the bytes
//! ([`BlobValue::to_identity_cbor`]).

use std::fmt;

use cid::Cid;
use pieces::{ListRoot, ValueId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::Result;

/// Keeps a key's fingerprint apart from any other BLAKE3 hash of its bytes.
const KEY_ID_CONTEXT: &str = "defradb 2026-12-25 blob piece key id";

/// The AES-256 key an encrypted value's pieces are sealed with.
#[derive(Clone, PartialEq, Eq, Hash, zeroize::ZeroizeOnDrop)]
pub struct PieceKey([u8; 32]);

impl PieceKey {
    pub fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn id(&self) -> KeyId {
        KeyId(blake3::derive_key(KEY_ID_CONTEXT, &self.0))
    }
}

impl std::fmt::Debug for PieceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PieceKey(..)")
    }
}

/// Names a piece key without revealing it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyId([u8; 32]);

impl KeyId {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Strict, so one id has one text.
    fn from_lower_hex(text: &str) -> Option<Self> {
        if text.len() != 64 {
            return None;
        }
        let mut bytes = [0u8; 32];
        let (pairs, _) = text.as_bytes().as_chunks::<2>();
        for (index, pair) in pairs.iter().enumerate() {
            let high = lower_hex_digit(pair[0])?;
            let low = lower_hex_digit(pair[1])?;
            bytes[index] = high << 4 | low;
        }
        Some(Self(bytes))
    }
}

fn lower_hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyId({self})")
    }
}

/// What a sealed value's key is stored under. The key id is part of it, so a
/// forged block cannot put a wrong key in the right one's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SealRef {
    pub root: ListRoot,
    pub key: KeyId,
}

impl fmt::Display for SealRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.root.to_cid(), self.key)
    }
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum SealRefError {
    /// No `.` separates the root from the key id.
    #[error("seal reference {0} has no '.' between its root and key id")]
    MissingDot(String),
    /// The root's text is not a CID that names a piece list.
    #[error("seal reference root {0} is not a piece list root CID")]
    NotListRoot(String),
    /// The key id is not 64 lowercase hex digits.
    #[error("seal reference key id {0} is not 64 lowercase hex digits")]
    BadKeyId(String),
}

impl std::str::FromStr for SealRef {
    type Err = SealRefError;

    fn from_str(text: &str) -> std::result::Result<Self, Self::Err> {
        let (root, key) = text
            .split_once('.')
            .ok_or_else(|| SealRefError::MissingDot(text.to_owned()))?;
        let cid = Cid::try_from(root).map_err(|_| SealRefError::NotListRoot(root.to_owned()))?;
        let root =
            ListRoot::from_cid(&cid).map_err(|_| SealRefError::NotListRoot(root.to_owned()))?;
        let key =
            KeyId::from_lower_hex(key).ok_or_else(|| SealRefError::BadKeyId(key.to_owned()))?;
        Ok(Self { root, key })
    }
}

/// The root of a piece list over sealed bytes, with the key that opens them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SealedPieces {
    seal: SealRef,
    /// Absent in a value read from JSON, which never shows the key.
    key: Option<PieceKey>,
}

impl SealedPieces {
    pub fn seal(&self) -> SealRef {
        self.seal
    }

    pub fn root(&self) -> ListRoot {
        self.seal.root
    }

    pub fn key(&self) -> Option<&PieceKey> {
        self.key.as_ref()
    }
}

/// Where a Blob's bytes are.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BlobBody {
    /// Every byte, for a value small enough to store beside the document.
    Inline(Vec<u8>),
    /// The root of the value's piece list, a locator the bytes are fetched by.
    Pieces(ListRoot),
    /// Pieces that hold the value encrypted. Boxed so a key does not make every
    /// document value larger.
    Sealed(Box<SealedPieces>),
    /// The identity alone, which is all a block carries: the bytes are
    /// elsewhere, inline beside the document or behind the pieces.
    Identity,
}

/// What a `{hash, size, bytes}` or `{hash, size, pieces}` map can be wrong
/// about.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum BlobValueError {
    /// A CID that carries no BLAKE3 value hash: another codec, or another
    /// multihash.
    #[error("CID {0} does not name a blob: a hash is a CIDv1 with the raw codec (or the DAG-CBOR codec for pieces) and a BLAKE3-256 multihash")]
    NotBlobHash(String),
    /// Inline bytes that do not hash to the value's `hash`.
    #[error("blob bytes do not hash to {hash}")]
    HashMismatch { hash: String },
    /// Inline bytes whose length is not the value's `size`.
    #[error("blob of {actual} bytes is not the {size} bytes its size names")]
    SizeMismatch { size: u64, actual: u64 },
    /// A map carrying both forms.
    #[error("a blob is a map of {{hash, size, bytes}}, {{hash, size, pieces}} or {{hash, size}}")]
    BadShape,
}

/// The value of a `Blob` field: its content identity, and the form its bytes
/// take.
#[derive(Debug, Clone)]
pub struct BlobValue {
    id: ValueId,
    body: BlobBody,
}

/// By identity alone: the two forms of one value's bytes are one value.
impl PartialEq for BlobValue {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for BlobValue {}

/// By identity alone, for the same reason equality is.
impl std::hash::Hash for BlobValue {
    fn hash<H>(&self, state: &mut H)
    where
        H: std::hash::Hasher,
    {
        std::hash::Hash::hash(&self.id, state);
    }
}

impl BlobBody {
    pub fn sealed(root: ListRoot, key: PieceKey) -> Self {
        let seal = SealRef {
            root,
            key: key.id(),
        };
        Self::Sealed(Box::new(SealedPieces {
            seal,
            key: Some(key),
        }))
    }

    /// For a value read back without its key.
    pub fn sealed_ref(seal: SealRef) -> Self {
        Self::Sealed(Box::new(SealedPieces { seal, key: None }))
    }
}

impl BlobValue {
    /// The value of `bytes`, stored inline and named by their own hash.
    pub fn inline(bytes: Vec<u8>) -> Self {
        Self {
            id: ValueId::of(&bytes),
            body: BlobBody::Inline(bytes),
        }
    }

    /// The value `id` names, in the form `body` holds it.
    ///
    /// Inline bytes are refused when they are not the bytes `id` names, so a
    /// value read from a peer cannot claim one identity and hold another.
    pub fn with_body(id: ValueId, body: BlobBody) -> crate::Result<Self> {
        Ok(Self::checked(id, body)?)
    }

    fn checked(id: ValueId, body: BlobBody) -> std::result::Result<Self, BlobValueError> {
        if let BlobBody::Inline(bytes) = &body {
            if bytes.len() as u64 != id.size() {
                return Err(BlobValueError::SizeMismatch {
                    size: id.size(),
                    actual: bytes.len() as u64,
                });
            }
            if ValueId::of(bytes) != id {
                return Err(BlobValueError::HashMismatch {
                    hash: id.to_cid().to_string(),
                });
            }
        }
        Ok(Self { id, body })
    }

    /// The value a JSON map `{hash, size}` or `{hash, size, bytes}` names:
    /// the form a document's JSON view writes a Blob in, a lens round trip
    /// included. `None` when the text names no value, or the bytes are not the
    /// ones the identity names.
    pub fn from_identity(hash: &str, size: u64, bytes: Option<Vec<u8>>) -> Option<Self> {
        let cid = Cid::try_from(hash).ok()?;
        let id = ValueId::from_cid(&cid, size).ok()?;
        let body = match bytes {
            Some(bytes) => BlobBody::Inline(bytes),
            None => BlobBody::Identity,
        };
        Self::with_body(id, body).ok()
    }

    /// The value a field's CBOR map holds: `{hash, size}`, with the bytes or
    /// the pieces root, and the error a map names a value it does not hold.
    ///
    /// `None` when the map is no Blob's at all — every Blob map names its hash
    /// as the CID's bytes, which a JSON map cannot — so a decoder reads another
    /// map as what it is.
    pub fn from_value(value: &ciborium::Value) -> Option<crate::Result<Self>> {
        let entries = value.as_map()?;
        let named = |name: &str| {
            entries
                .iter()
                .find(|(key, _)| key.as_text() == Some(name))
                .map(|(_, value)| value)
        };
        let (Some(hash), Some(size)) = (named("hash"), named("size")) else {
            return None;
        };
        // A Blob's hash is a CID's bytes; a text hash is a JSON map's, so the
        // map is no Blob's.
        hash.as_bytes()?;
        let only_blob_keys = entries.iter().all(|(key, _)| {
            matches!(
                key.as_text(),
                Some("hash" | "size" | "bytes" | "pieces" | "key")
            )
        });
        if !only_blob_keys {
            return Some(Err(BlobValueError::BadShape.into()));
        }
        Some(
            Self::from_named(hash, size, named("bytes"), named("pieces"), named("key"))
                .map_err(Into::into),
        )
    }

    fn from_named(
        hash: &ciborium::Value,
        size: &ciborium::Value,
        bytes: Option<&ciborium::Value>,
        pieces: Option<&ciborium::Value>,
        key: Option<&ciborium::Value>,
    ) -> std::result::Result<Self, BlobValueError> {
        let size = size
            .as_integer()
            .and_then(|size| u64::try_from(i128::from(size)).ok())
            .ok_or(BlobValueError::BadShape)?;
        let hash = cid_of(hash)?;
        let id = ValueId::from_cid(&hash, size)
            .map_err(|_| BlobValueError::NotBlobHash(hash.to_string()))?;
        let key = match key {
            Some(key) => {
                let bytes: [u8; 32] = key
                    .as_bytes()
                    .ok_or(BlobValueError::BadShape)?
                    .as_slice()
                    .try_into()
                    .map_err(|_| BlobValueError::BadShape)?;
                Some(PieceKey::new(bytes))
            }
            None => None,
        };
        let body = match (bytes, pieces, key) {
            (Some(bytes), None, None) => {
                BlobBody::Inline(bytes.as_bytes().ok_or(BlobValueError::BadShape)?.to_vec())
            }
            (None, Some(pieces), key) => {
                let root = cid_of(pieces)?;
                let root = ListRoot::from_cid(&root)
                    .map_err(|_| BlobValueError::NotBlobHash(root.to_string()))?;
                match key {
                    Some(key) => BlobBody::sealed(root, key),
                    None => BlobBody::Pieces(root),
                }
            }
            (None, None, None) => BlobBody::Identity,
            _ => return Err(BlobValueError::BadShape),
        };
        Self::checked(id, body)
    }

    /// The identity the value's bytes have, whatever form they are stored in.
    pub fn id(&self) -> ValueId {
        self.id
    }

    /// Where the value's bytes are.
    pub fn body(&self) -> &BlobBody {
        &self.body
    }

    /// This value by its identity alone, as a block of it carries: the same
    /// value, with no claim about where its bytes are.
    pub fn identity_only(&self) -> Self {
        Self {
            id: self.id,
            body: BlobBody::Identity,
        }
    }

    /// What an index entry holds for this value: the hash, then the size. The
    /// bytes themselves may be far too long for a key.
    pub fn index_key(&self) -> [u8; 40] {
        let mut key = [0; 40];
        key[..32].copy_from_slice(self.id.hash());
        key[32..].copy_from_slice(&self.id.size().to_be_bytes());
        key
    }

    /// The bytes themselves, for a value stored inline.
    pub fn inline_bytes(&self) -> Option<&[u8]> {
        match &self.body {
            BlobBody::Inline(bytes) => Some(bytes),
            BlobBody::Pieces(_) | BlobBody::Sealed(_) | BlobBody::Identity => None,
        }
    }

    /// The root of the value's piece list, for a value cut into pieces.
    pub fn pieces_root(&self) -> Option<ListRoot> {
        match &self.body {
            BlobBody::Pieces(root) => Some(*root),
            BlobBody::Sealed(sealed) => Some(sealed.root()),
            BlobBody::Inline(_) | BlobBody::Identity => None,
        }
    }

    pub fn seal(&self) -> Option<SealRef> {
        match &self.body {
            BlobBody::Sealed(sealed) => Some(sealed.seal()),
            _ => None,
        }
    }

    /// The key that seals a value's pieces, when it carries one.
    pub fn sealed_key(&self) -> Option<&PieceKey> {
        match &self.body {
            BlobBody::Sealed(sealed) => sealed.key(),
            _ => None,
        }
    }

    /// True for a value whose pieces are sealed.
    pub fn is_sealed(&self) -> bool {
        matches!(self.body, BlobBody::Sealed(_))
    }

    /// The byte length of the whole value.
    pub fn size(&self) -> u64 {
        self.id.size()
    }

    /// True only for the value of no bytes.
    pub fn is_empty(&self) -> bool {
        self.id.is_empty()
    }

    /// The CBOR bytes of this value, as a field block stores them.
    pub fn to_cbor(&self) -> Result<Vec<u8>> {
        crate::cbor::to_vec(self)
    }

    /// A value read back from the CBOR bytes of a field block.
    pub fn from_cbor(bytes: &[u8]) -> Result<Self> {
        crate::cbor::from_slice(bytes)
    }

    /// The CBOR of the `{hash, size}` map a document's identity carries for
    /// this field, which names the bytes and not the form they are stored in.
    pub fn to_identity_cbor(&self) -> Result<Vec<u8>> {
        crate::cbor::to_vec(&self.identity_fields())
    }

    /// [`Self::to_identity_cbor`] as the value a document's CBOR map holds.
    pub fn identity_value(&self) -> ciborium::Value {
        ciborium::Value::serialized(&self.identity_fields())
            .expect("a CID's bytes and a length always serialize")
    }

    fn identity_fields(&self) -> IdentityFields {
        IdentityFields {
            hash: self.id.to_cid(),
            size: self.id.size(),
        }
    }
}

impl fmt::Display for BlobValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.id)
    }
}

/// The identity a document's id carries for a Blob field: what the bytes are,
/// never where they are.
#[derive(Serialize)]
struct IdentityFields {
    #[serde(serialize_with = "serialize_cid")]
    hash: Cid,
    size: u64,
}

/// The map an inline value is written as.
#[derive(Serialize)]
struct InlineFields<'a> {
    #[serde(serialize_with = "serialize_cid")]
    hash: Cid,
    size: u64,
    #[serde(with = "serde_bytes")]
    bytes: &'a [u8],
}

/// The map a value cut into pieces is written as.
#[derive(Serialize)]
struct PiecesFields {
    #[serde(serialize_with = "serialize_cid")]
    hash: Cid,
    size: u64,
    #[serde(serialize_with = "serialize_cid")]
    pieces: Cid,
}

/// The map a sealed value is written as: the root beside its key.
#[derive(Serialize)]
struct SealedFields<'a> {
    #[serde(serialize_with = "serialize_cid")]
    hash: Cid,
    size: u64,
    #[serde(serialize_with = "serialize_cid")]
    pieces: Cid,
    #[serde(serialize_with = "serialize_key")]
    key: &'a PieceKey,
}

impl Serialize for BlobValue {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let hash = self.id.to_cid();
        match &self.body {
            BlobBody::Inline(bytes) => InlineFields {
                hash,
                size: self.id.size(),
                bytes,
            }
            .serialize(serializer),
            BlobBody::Pieces(root) => PiecesFields {
                hash,
                size: self.id.size(),
                pieces: root.to_cid(),
            }
            .serialize(serializer),
            BlobBody::Sealed(sealed) => {
                let Some(key) = sealed.key() else {
                    return Err(serde::ser::Error::custom(
                        "a sealed blob cannot be written without its key",
                    ));
                };
                SealedFields {
                    hash,
                    size: self.id.size(),
                    pieces: sealed.root().to_cid(),
                    key,
                }
                .serialize(serializer)
            }
            BlobBody::Identity => self.identity_fields().serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for BlobValue {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(deserialize_with = "deserialize_cid")]
            hash: Cid,
            size: u64,
            #[serde(default, deserialize_with = "deserialize_opt_bytes")]
            bytes: Option<Vec<u8>>,
            #[serde(default, deserialize_with = "deserialize_opt_cid")]
            pieces: Option<Cid>,
            #[serde(default, deserialize_with = "deserialize_opt_key")]
            key: Option<PieceKey>,
        }

        let Fields {
            hash,
            size,
            bytes,
            pieces,
            key,
        } = Fields::deserialize(deserializer)?;
        let id = ValueId::from_cid(&hash, size)
            .map_err(|_| serde::de::Error::custom(BlobValueError::NotBlobHash(hash.to_string())))?;
        let body = match (bytes, pieces, key) {
            (Some(bytes), None, None) => BlobBody::Inline(bytes),
            (None, Some(pieces), key) => {
                let root = ListRoot::from_cid(&pieces).map_err(|_| {
                    serde::de::Error::custom(BlobValueError::NotBlobHash(pieces.to_string()))
                })?;
                match key {
                    Some(key) => BlobBody::sealed(root, key),
                    None => BlobBody::Pieces(root),
                }
            }
            (None, None, None) => BlobBody::Identity,
            _ => return Err(serde::de::Error::custom(BlobValueError::BadShape)),
        };
        BlobValue::with_body(id, body).map_err(serde::de::Error::custom)
    }
}

/// A CID as its bytes: the only form a CID takes inside CBOR here.
fn cid_of(value: &ciborium::Value) -> std::result::Result<Cid, BlobValueError> {
    let bytes = value.as_bytes().ok_or(BlobValueError::BadShape)?;
    Cid::try_from(bytes.as_slice()).map_err(|_| BlobValueError::BadShape)
}

fn serialize_cid<S>(cid: &Cid, serializer: S) -> std::result::Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_bytes(cid.to_bytes().as_slice())
}

fn deserialize_cid<'de, D>(deserializer: D) -> std::result::Result<Cid, D::Error>
where
    D: Deserializer<'de>,
{
    let bytes = serde_bytes::ByteBuf::deserialize(deserializer)?;
    Cid::try_from(bytes.as_ref()).map_err(serde::de::Error::custom)
}

fn deserialize_opt_cid<'de, D>(deserializer: D) -> std::result::Result<Option<Cid>, D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_cid(deserializer).map(Some)
}

fn deserialize_opt_bytes<'de, D>(deserializer: D) -> std::result::Result<Option<Vec<u8>>, D::Error>
where
    D: Deserializer<'de>,
{
    serde_bytes::ByteBuf::deserialize(deserializer).map(|bytes| Some(bytes.into_vec()))
}

fn serialize_key<S>(key: &PieceKey, serializer: S) -> std::result::Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_bytes(key.as_bytes())
}

fn deserialize_opt_key<'de, D>(deserializer: D) -> std::result::Result<Option<PieceKey>, D::Error>
where
    D: Deserializer<'de>,
{
    let bytes = serde_bytes::ByteBuf::deserialize(deserializer)?;
    let key: [u8; 32] = bytes
        .as_ref()
        .try_into()
        .map_err(|_| serde::de::Error::custom(BlobValueError::BadShape))?;
    Ok(Some(PieceKey::new(key)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inline() -> BlobValue {
        BlobValue::inline(b"talk.wav".to_vec())
    }

    fn pieces() -> BlobValue {
        let inline = inline();
        BlobValue::with_body(inline.id(), BlobBody::Pieces(ListRoot::of(b"talk.wav")))
            .expect("a root names any value")
    }

    fn map_entries(value: &BlobValue) -> Vec<(String, ciborium::Value)> {
        let decoded: ciborium::Value =
            ciborium::from_reader(value.to_cbor().expect("encode").as_slice()).expect("cbor value");
        decoded
            .as_map()
            .expect("a map")
            .iter()
            .map(|(key, value)| {
                (
                    key.as_text().expect("a text key").to_string(),
                    value.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn cbor_round_trip_keeps_inline_bytes() {
        let value = inline();
        let bytes = value.to_cbor().expect("encode");
        assert_eq!(BlobValue::from_cbor(&bytes).expect("decode"), value);
    }

    #[test]
    fn cbor_round_trip_keeps_a_pieces_root() {
        let value = pieces();
        let bytes = value.to_cbor().expect("encode");
        let decoded = BlobValue::from_cbor(&bytes).expect("decode");
        assert_eq!(decoded, value);
        assert_eq!(decoded.pieces_root(), value.pieces_root());
    }

    #[test]
    fn cbor_inline_is_a_hash_size_bytes_map() {
        let value = inline();
        let entries = map_entries(&value);
        let keys: Vec<&str> = entries.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["hash", "size", "bytes"]);
        assert_eq!(
            entries[0].1.as_bytes().expect("hash bytes").as_slice(),
            value.id().to_cid().to_bytes().as_slice()
        );
        assert_eq!(entries[1].1.as_integer(), Some(8.into()));
        assert_eq!(
            entries[2].1.as_bytes().expect("the bytes").as_slice(),
            b"talk.wav"
        );
    }

    #[test]
    fn cbor_pieces_is_a_hash_size_pieces_map() {
        let value = pieces();
        let entries = map_entries(&value);
        let keys: Vec<&str> = entries.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["hash", "size", "pieces"]);
        assert_eq!(
            entries[2].1.as_bytes().expect("root bytes").as_slice(),
            value
                .pieces_root()
                .expect("a root")
                .to_cid()
                .to_bytes()
                .as_slice()
        );
    }

    #[test]
    fn a_decode_refuses_bytes_that_do_not_hash_to_the_value() {
        let value = inline();
        let mut entries = map_entries(&value);
        entries[2].1 = ciborium::Value::Bytes(b"other.wav".to_vec());
        let bytes = crate::cbor::to_vec(&ciborium::Value::Map(
            entries
                .into_iter()
                .map(|(key, value)| (ciborium::Value::Text(key), value))
                .collect(),
        ))
        .expect("encode");
        assert!(BlobValue::from_cbor(&bytes).is_err());
    }

    #[test]
    fn a_decode_refuses_bytes_of_another_length() {
        let value = BlobValue::inline(b"a longer value".to_vec());
        let bytes = crate::cbor::to_vec(&BlobValue {
            id: ValueId::from_cid(&value.id().to_cid(), 3).expect("a value cid"),
            body: value.body().clone(),
        })
        .expect("encode");
        assert!(BlobValue::from_cbor(&bytes).is_err());
    }

    #[test]
    fn a_build_refuses_inline_bytes_of_another_identity() {
        let id = ValueId::of(b"talk.wav");
        assert!(matches!(
            BlobValue::with_body(id, BlobBody::Inline(b"other.wav".to_vec())),
            Err(crate::Error::Blob(BlobValueError::SizeMismatch { .. }))
        ));
        assert!(matches!(
            BlobValue::with_body(id, BlobBody::Inline(b"talk.waX".to_vec())),
            Err(crate::Error::Blob(BlobValueError::HashMismatch { .. }))
        ));
    }

    #[test]
    fn a_value_reads_the_map_a_field_stores() {
        let value = pieces();
        let stored: ciborium::Value =
            ciborium::from_reader(value.to_cbor().expect("encode").as_slice()).expect("cbor value");
        let decoded = BlobValue::from_value(&stored)
            .expect("a blob map")
            .expect("a value");
        assert_eq!(decoded, value);
        assert_eq!(decoded.pieces_root(), value.pieces_root());
    }

    #[test]
    fn a_value_reads_the_identity_map_alone() {
        let value = inline();
        let stored: ciborium::Value =
            ciborium::from_reader(value.to_identity_cbor().expect("identity").as_slice())
                .expect("cbor value");
        let decoded = BlobValue::from_value(&stored)
            .expect("a blob map")
            .expect("a value");
        assert_eq!(decoded, value);
        assert_eq!(decoded.body(), &BlobBody::Identity);
    }

    #[test]
    fn a_value_read_refuses_bytes_that_do_not_hash_to_it() {
        let value = inline();
        let mut entries = map_entries(&value);
        entries[2].1 = ciborium::Value::Bytes(b"talk.waX".to_vec());
        let stored = ciborium::Value::Map(
            entries
                .into_iter()
                .map(|(key, value)| (ciborium::Value::Text(key), value))
                .collect(),
        );
        assert!(matches!(
            BlobValue::from_value(&stored),
            Some(Err(crate::Error::Blob(BlobValueError::HashMismatch { .. })))
        ));
    }

    #[test]
    fn a_map_without_both_names_is_no_value() {
        let stored = ciborium::Value::Map(vec![(
            ciborium::Value::Text("hash".into()),
            ciborium::Value::Bytes(inline().id().to_cid().to_bytes()),
        )]);
        assert!(BlobValue::from_value(&stored).is_none());
    }

    #[test]
    fn the_two_forms_of_one_value_are_one_value() {
        let inline = inline();
        let pieces = pieces();
        assert_eq!(inline, pieces);
        assert_eq!(inline.id(), pieces.id());
        assert_eq!(
            inline.to_identity_cbor().expect("identity"),
            pieces.to_identity_cbor().expect("identity")
        );
    }

    #[test]
    fn identity_cbor_is_a_hash_and_size_map() {
        let decoded: ciborium::Value =
            ciborium::from_reader(inline().to_identity_cbor().expect("identity").as_slice())
                .expect("cbor value");
        let keys: Vec<&str> = decoded
            .as_map()
            .expect("a map")
            .iter()
            .map(|(key, _)| key.as_text().expect("a text key"))
            .collect();
        assert_eq!(keys, ["hash", "size"]);
    }

    const DEFAULT_KEY: [u8; 32] = [7u8; 32];

    fn seal() -> SealRef {
        SealRef {
            root: ListRoot::of(b"talk.wav"),
            key: PieceKey::new(DEFAULT_KEY).id(),
        }
    }

    fn sealed() -> BlobValue {
        let inline = inline();
        BlobValue::with_body(
            inline.id(),
            BlobBody::sealed(ListRoot::of(b"talk.wav"), PieceKey::new(DEFAULT_KEY)),
        )
        .expect("a root names any value")
    }

    #[test]
    fn cbor_round_trip_keeps_a_sealed_root_and_key() {
        let value = sealed();
        let bytes = value.to_cbor().expect("encode");
        let decoded = BlobValue::from_cbor(&bytes).expect("decode");
        assert_eq!(decoded, value);
        assert_eq!(decoded.pieces_root(), value.pieces_root());
        assert_eq!(decoded.sealed_key(), value.sealed_key());
        assert!(decoded.is_sealed());
        assert_eq!(decoded.sealed_key().expect("a key").as_bytes(), &[7u8; 32]);
    }

    #[test]
    fn a_value_reads_the_sealed_map_a_field_stores() {
        let value = sealed();
        let stored: ciborium::Value =
            ciborium::from_reader(value.to_cbor().expect("encode").as_slice()).expect("cbor value");
        let decoded = BlobValue::from_value(&stored)
            .expect("a blob map")
            .expect("a value");
        assert_eq!(decoded, value);
        assert_eq!(decoded.sealed_key(), value.sealed_key());
        assert!(decoded.is_sealed());
    }

    #[test]
    fn cbor_sealed_is_a_hash_size_pieces_key_map() {
        let value = sealed();
        let entries = map_entries(&value);
        let keys: Vec<&str> = entries.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["hash", "size", "pieces", "key"]);
        assert_eq!(
            entries[3].1.as_bytes().expect("key bytes").as_slice(),
            &[7u8; 32]
        );
    }

    fn stored_map(entries: Vec<(String, ciborium::Value)>) -> ciborium::Value {
        ciborium::Value::Map(
            entries
                .into_iter()
                .map(|(key, value)| (ciborium::Value::Text(key), value))
                .collect(),
        )
    }

    #[test]
    fn a_map_with_a_key_and_no_pieces_is_bad_shape() {
        let value = pieces();
        let mut entries: Vec<(String, ciborium::Value)> = map_entries(&value)
            .into_iter()
            .filter(|(key, _)| key != "pieces")
            .collect();
        entries.push(("key".into(), ciborium::Value::Bytes(vec![7u8; 32])));
        let stored = stored_map(entries);
        assert!(matches!(
            BlobValue::from_value(&stored),
            Some(Err(crate::Error::Blob(BlobValueError::BadShape)))
        ));
        let bytes = crate::cbor::to_vec(&stored).expect("encode");
        assert!(BlobValue::from_cbor(&bytes).is_err());
    }

    #[test]
    fn a_map_with_a_key_and_bytes_is_bad_shape() {
        let value = inline();
        let mut entries = map_entries(&value);
        entries.push(("key".into(), ciborium::Value::Bytes(vec![7u8; 32])));
        let stored = stored_map(entries);
        assert!(matches!(
            BlobValue::from_value(&stored),
            Some(Err(crate::Error::Blob(BlobValueError::BadShape)))
        ));
        let bytes = crate::cbor::to_vec(&stored).expect("encode");
        assert!(BlobValue::from_cbor(&bytes).is_err());
    }

    #[test]
    fn a_map_with_a_short_or_long_key_is_bad_shape() {
        for key_len in [0usize, 16, 31, 33, 64] {
            let value = sealed();
            let mut entries = map_entries(&value);
            entries[3].1 = ciborium::Value::Bytes(vec![7u8; key_len]);
            let stored = stored_map(entries);
            assert!(matches!(
                BlobValue::from_value(&stored),
                Some(Err(crate::Error::Blob(BlobValueError::BadShape)))
            ));
            let bytes = crate::cbor::to_vec(&stored).expect("encode");
            assert!(BlobValue::from_cbor(&bytes).is_err());
        }
    }

    #[test]
    fn writing_a_sealed_value_without_a_key_fails() {
        let value = BlobValue::with_body(inline().id(), BlobBody::sealed_ref(seal()))
            .expect("a root names any value");
        assert_eq!(value.sealed_key(), None);
        assert_eq!(value.seal(), Some(seal()));
        assert!(value.to_cbor().is_err());
        assert!(crate::cbor::to_vec(&value).is_err());
    }

    #[test]
    fn a_sealed_value_names_its_root_and_key_fingerprint() {
        assert_eq!(sealed().seal(), Some(seal()));
        assert_eq!(
            seal().key.as_bytes(),
            &blake3::derive_key(KEY_ID_CONTEXT, &DEFAULT_KEY)
        );
    }

    #[test]
    fn a_seal_ref_text_round_trips() {
        let seal = seal();
        let text = seal.to_string();
        assert_eq!(
            text,
            format!("{}.{}", ListRoot::of(b"talk.wav").to_cid(), seal.key)
        );
        assert_eq!(text.parse::<SealRef>().expect("a seal ref"), seal);
    }

    #[test]
    fn a_seal_ref_text_refuses_each_bad_shape() {
        let seal = seal();
        let root = seal.root.to_cid().to_string();
        let id = seal.key.to_string();
        assert_eq!(id.len(), 64);
        for bad in [root.clone(), format!("{root}{id}"), String::new()] {
            assert!(
                matches!(bad.parse::<SealRef>(), Err(SealRefError::MissingDot(_))),
                "{bad}"
            );
        }
        let piece = crate::PieceHash::of(b"a piece").to_cid().to_string();
        for bad in [piece, "not-a-cid".to_owned()] {
            assert!(
                matches!(
                    format!("{bad}.{id}").parse::<SealRef>(),
                    Err(SealRefError::NotListRoot(_))
                ),
                "{bad}"
            );
        }
        for bad in [
            id[..63].to_owned(),
            format!("{id}0"),
            id.to_uppercase(),
            "g".repeat(64),
        ] {
            assert!(
                matches!(
                    format!("{root}.{bad}").parse::<SealRef>(),
                    Err(SealRefError::BadKeyId(_))
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_sealed_values_debug_hides_its_key() {
        let printed = format!("{:?}", sealed());
        assert!(!printed.contains("7, 7, 7"));
        for needle in ["[7, 7", "07, 07", "0707", "BwcH"] {
            assert!(!printed.contains(needle), "{printed}");
        }
    }
}
