//! Reading just enough of a block to tell whether it is a record, and which.
//!
//! A record is a DAG-CBOR map with a `$dbk` text key, and a state record also a
//! `kind` one. The `$dbk` names the record for every block; the state sub-kind
//! is read only once the block is known to be a state record, so a payload or a
//! newer minor's record may hold a `kind` field of any type. Every other value
//! is skipped without being built, so a large block costs no more than following
//! its CBOR heads, and a block that is not a map is refused at its first byte.

use std::fmt;

use serde::de::{self, Deserialize, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::error::{Error, Result};
use crate::record::{COLL, DOC, HEADER, STATE, TRAILER};

/// The key that names a state record's sub-kind.
pub const STATE_KIND_KEY: &str = "kind";

/// The DAG-CBOR decoder's recursion budget: the nested decoder calls one decode
/// may make, which is `cbor4ii`'s `SliceReader` limit.
///
/// A list or a map costs two steps of it per level — the value and its accessor —
/// so it is a count of decoder calls, not a depth. A record refused for it is one
/// this crate's reader refuses.
pub const DECODER_BUDGET: u32 = 256;

/// A record's `$dbk` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// One of the kinds this version reads.
    Known(&'static str),
    /// A `$dbk` a newer minor version may define.
    Unknown(String),
}

/// The fields a classifying walk settles: a record's kind, and a state record's
/// sub-kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fields {
    pub kind: Option<Kind>,
    pub subkind: Option<String>,
}

/// The kind and sub-kind a block's bytes name.
///
/// A block's payload is opaque here, so bytes that do not read as a DAG-CBOR map
/// are a plain block rather than a damaged record. A map only has to follow the
/// record rules once it names a `$dbk`: a payload's own `kind` field, of any
/// type, and its trailing bytes are none of this walk's business.
pub fn read_fields(bytes: &[u8]) -> Result<Fields> {
    // Major type 5 with a definite length: every record is one, and anything
    // else is a block's payload that this crate never looks inside.
    if !matches!(bytes.first(), Some(0xa0..=0xbb)) {
        // An indefinite-length map is not DAG-CBOR at all, and the strict walk
        // refuses it before it reads a key, so a `$dbk` inside it would never be
        // seen. It is still a record an importer must not store as a payload,
        // and a map the loose scan cannot follow might hold one anywhere.
        if bytes.first() == Some(&0xbf) && names_kind(bytes) != Named::None {
            return Err(Error::UnknownRecord(
                "a record whose kind does not read".to_string(),
            ));
        }
        return Ok(Fields::default());
    }
    let mut fields = walk(bytes)?;
    if fields.kind.as_ref() == Some(&Kind::Known(STATE)) {
        // Only a state record reads its `kind`, and only there must it be text.
        fields.subkind = read_subkind(bytes)?;
    }
    Ok(fields)
}

/// The `$dbk` a map names, refusing two of them and bytes after the map.
fn walk(bytes: &[u8]) -> Result<Fields> {
    let mut deserializer = serde_ipld_dagcbor::de::Deserializer::from_slice(bytes);
    let mut cast_names_kind = false;
    let seed = KindSeed {
        names_kind: &mut cast_names_kind,
    };
    let fields = match seed.deserialize(&mut deserializer) {
        Ok(fields) => fields,
        // A map that names a `$dbk` and then fails is a damaged record, not a
        // block: an importer must not store it as a payload. Bytes that never
        // name a kind are a payload's, which this crate never looks inside.
        //
        // A record that names a kind and runs past the decoder's budget is its
        // own failure: the reader refuses that archive, so the writer refuses the
        // record rather than emitting one its own reader turns down.
        Err(error) if cast_names_kind || names_kind(bytes) != Named::None => {
            if matches!(error, serde_ipld_dagcbor::DecodeError::DepthOverflow { .. }) {
                return Err(Error::RecordTooDeep {
                    max: DECODER_BUDGET,
                });
            }
            return Err(Error::UnknownRecord(
                "a record whose kind does not read".to_string(),
            ));
        }
        Err(_) => return Ok(Fields::default()),
    };
    if fields.kind.is_none() {
        // A payload this walk looked into, not a record.
        return Ok(fields);
    }
    // A record is exactly one DAG-CBOR value: bytes after it are damage, not
    // part of a record.
    if deserializer.end().is_err() {
        return Err(Error::UnknownRecord(
            "a record with bytes after it".to_string(),
        ));
    }
    Ok(fields)
}

/// A state record's `kind` value, which must be text.
fn read_subkind(bytes: &[u8]) -> Result<Option<String>> {
    let mut deserializer = serde_ipld_dagcbor::de::Deserializer::from_slice(bytes);
    SubkindSeed
        .deserialize(&mut deserializer)
        .map_err(|failure| Error::UnknownRecord(failure.to_string()))
}

/// The bytes of one CBOR item's head: its major type, its length when it has
/// one (an int's value, a string's or array's length), and what follows it.
pub(crate) fn head(bytes: &[u8]) -> Option<(u8, u64, &[u8])> {
    let (&first, rest) = bytes.split_first()?;
    let major = first >> 5;
    let width = match first & 0x1f {
        value @ 0..=23 => return Some((major, u64::from(value), rest)),
        24 => 1,
        25 => 2,
        26 => 4,
        27 => 8,
        // An indefinite length: the walk that asks for this never accepts one.
        _ => return None,
    };
    let (value, rest) = rest.split_at_checked(width)?;
    // CBOR writes a head's extra bytes most significant first.
    let value = value
        .iter()
        .fold(0u64, |value, &byte| (value << 8) | u64::from(byte));
    Some((major, value, rest))
}

/// The count that marks a scope ending at a break rather than at a number.
const INDEFINITE: u64 = u64::MAX;

/// The most indefinite containers one walk follows into.
///
/// A level of an indefinite container costs a step of the decoder's budget, two
/// of `DECODER_BUDGET` a level, so this is the depth the strict decoder reads to
/// and no more. A value nested past it is one this scan does not follow: the
/// answer says so rather than growing a stack no section's bytes pay for.
const MAX_NESTING: usize = DECODER_BUDGET as usize / 2;

/// Why a walk stopped before the item it was given ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unfollowed {
    /// An indefinite container nests past [`MAX_NESTING`], a shape no DAG-CBOR
    /// value has and the strict decoder refuses for its depth.
    TooDeep,
    /// The bytes are not a CBOR item this walk can follow: a head it cannot read,
    /// a length its bytes do not hold, or a break outside a container.
    Malformed,
}

/// Hears each item a [`crawl`] steps over: its major type and the length in its
/// head.
pub(crate) trait NoteItem: FnMut(u8, u64) {}

impl<F> NoteItem for F where F: FnMut(u8, u64) {}

/// Walks one CBOR item, calling `note` with each item's major type and the length
/// in its head, and answers the bytes after it.
///
/// An explicit count of the items left to step over, not recursion: a definite
/// container only adds its items to the count, so nesting that costs no memory at
/// all. An indefinite one has no count to add, its end being a break, so the
/// count to resume is kept for each of those — in a fixed array, one step a
/// level, capped at the depth the strict decoder reads. Nothing here allocates,
/// whatever the bytes declare.
pub(crate) fn crawl<N>(bytes: &[u8], mut note: N) -> std::result::Result<&[u8], Unfollowed>
where
    N: NoteItem,
{
    let mut rest = bytes;
    // The items left to step over here, including a definite container's.
    let mut left = 1u64;
    // The count to resume for each open indefinite container, innermost last.
    let mut breaks = [0u64; MAX_NESTING];
    let mut open = 0usize;
    loop {
        if left == 0 {
            // Every item of the value is stepped over, or the enclosing
            // indefinite container goes on.
            if open == 0 {
                return Ok(rest);
            }
            open -= 1;
            left = breaks[open];
            continue;
        }
        if left != INDEFINITE {
            left -= 1;
        }
        let Some((&first, after)) = rest.split_first() else {
            return Err(Unfollowed::Malformed);
        };
        if first == 0xff {
            // A break ends the innermost indefinite container, and is one only
            // inside it.
            if open == 0 {
                return Err(Unfollowed::Malformed);
            }
            open -= 1;
            left = breaks[open];
            rest = after;
            continue;
        }
        if first & 0x1f == 0x1f {
            // An indefinite length, which no DAG-CBOR value has and the strict
            // walk refuses: it is stepped over all the same, so a `$dbk` after it
            // is still seen.
            match first >> 5 {
                // A byte or text string: definite-length chunks up to the break.
                2 | 3 => rest = skip_indefinite_string(after, first >> 5)?,
                // An array or a map: its items to the break, under the count to
                // resume once it closes.
                4 | 5 => {
                    if open == MAX_NESTING {
                        return Err(Unfollowed::TooDeep);
                    }
                    breaks[open] = left;
                    open += 1;
                    left = INDEFINITE;
                    rest = after;
                }
                // A break outside a container, or an indefinite int, tag or
                // simple value: nothing this scan can follow.
                _ => return Err(Unfollowed::Malformed),
            }
            continue;
        }
        let (major, value, after) = head(rest).ok_or(Unfollowed::Malformed)?;
        note(major, value);
        rest = after;
        match major {
            // A byte string or a text string: its bytes.
            2 | 3 => {
                rest = rest
                    .get(usize::try_from(value).map_err(|_| Unfollowed::Malformed)?..)
                    .ok_or(Unfollowed::Malformed)?;
            }
            // An array or a map's keys and values: their items join this count,
            // so no memory tracks the nesting.
            4 => left = add(left, value).ok_or(Unfollowed::Malformed)?,
            5 => {
                left = add(left, value.checked_mul(2).ok_or(Unfollowed::Malformed)?)
                    .ok_or(Unfollowed::Malformed)?
            }
            // A tag: the one item it names.
            6 => left = add(left, 1).ok_or(Unfollowed::Malformed)?,
            // An int or a simple value: its head was all of it.
            _ => {}
        }
    }
}

/// Skips one CBOR item, so a map's keys can be read without reading its values.
pub(crate) fn skip(bytes: &[u8]) -> Option<&[u8]> {
    crawl(bytes, |_, _| {}).ok()
}

/// `left` plus `more`, which an indefinite scope ignores: it consumes one item a
/// pass until a break, and a definite container inside it is consumed the same
/// way, so its own count adds nothing.
fn add(left: u64, more: u64) -> Option<u64> {
    if left == INDEFINITE {
        return Some(left);
    }
    left.checked_add(more)
}

/// Steps over an indefinite-length string's chunks to its break.
fn skip_indefinite_string(mut rest: &[u8], major: u8) -> std::result::Result<&[u8], Unfollowed> {
    loop {
        let (&first, after) = rest.split_first().ok_or(Unfollowed::Malformed)?;
        if first == 0xff {
            return Ok(after);
        }
        let (chunk_major, chunk_len, after) = head(rest).ok_or(Unfollowed::Malformed)?;
        if chunk_major != major {
            return Err(Unfollowed::Malformed);
        }
        rest = after
            .get(usize::try_from(chunk_len).map_err(|_| Unfollowed::Malformed)?..)
            .ok_or(Unfollowed::Malformed)?;
    }
}

/// What a map's own keys say about a record's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Named {
    /// A `$dbk` key is there.
    Kind,
    /// Every pair of the map was scanned and none named a kind, or the bytes are
    /// not a map this scan follows at all. Either way no marker was seen, and a
    /// payload's bytes are opaque here.
    None,
    /// The map holds an indefinite container nested past [`MAX_NESTING`].
    ///
    /// Those bytes are not DAG-CBOR, so they are no document, and the marker
    /// could be behind the value the scan could not follow: a block shaped that
    /// way is refused rather than kept as a payload an importer would store
    /// without ever reading its kind.
    Unscannable,
}

/// What a map's own keys say about its kind, read without the canonical key order
/// a record's walk enforces and without decoding any value.
///
/// A map that names a kind but whose keys are out of canonical order is not a
/// DAG-CBOR record, but it is still not a payload an importer may store: the walk
/// cannot read it, so this decides whether to refuse it as a damaged record. The
/// key is named before its value is stepped over, so a `$dbk` whose value the
/// scan cannot follow still names a record.
///
/// A map of either length is scanned: an indefinite one is not DAG-CBOR either,
/// the strict walk refusing before it reads a key, and its pairs run to a break.
pub(crate) fn names_kind(bytes: &[u8]) -> Named {
    match scan_pairs(bytes) {
        Ok(found) => found,
        Err(Unfollowed::TooDeep) => Named::Unscannable,
        // Bytes this scan cannot follow are not a record it can name, and a
        // payload's bytes are whatever they are.
        Err(Unfollowed::Malformed) => Named::None,
    }
}

/// The scan over a map's pairs, answering whether a `$dbk` key is among them.
fn scan_pairs(bytes: &[u8]) -> std::result::Result<Named, Unfollowed> {
    let (len, mut rest) = match bytes.first() {
        Some(0xbf) => (None, &bytes[1..]),
        _ => {
            let (major, len, rest) = head(bytes).ok_or(Unfollowed::Malformed)?;
            if major != 5 {
                return Ok(Named::None);
            }
            (Some(len), rest)
        }
    };
    let mut pairs = 0u64;
    loop {
        if rest.first() == Some(&0xff) {
            // A break ends an indefinite map, and named no kind before it.
            return Ok(Named::None);
        }
        if let Some(len) = len {
            // A definite map names its pairs, and one more is not this map.
            if pairs >= len {
                return Ok(Named::None);
            }
            pairs += 1;
        }
        let (key_major, key_len, after_head) = head(rest).ok_or(Unfollowed::Malformed)?;
        if key_major == 3 {
            let key_len = usize::try_from(key_len).map_err(|_| Unfollowed::Malformed)?;
            let (key, after_key) = after_head
                .split_at_checked(key_len)
                .ok_or(Unfollowed::Malformed)?;
            // The name is read before its value is skipped: a `$dbk` whose value
            // the scan cannot follow still names a record this crate must not
            // store.
            if key == crate::record::KIND_KEY.as_bytes() {
                return Ok(Named::Kind);
            }
            rest = crawl(after_key, |_, _| {}).map_err(|error| match error {
                Unfollowed::TooDeep => Unfollowed::TooDeep,
                Unfollowed::Malformed => Unfollowed::Malformed,
            })?;
        } else {
            // A key that is not text names no kind, but it is a key of this map
            // all the same: it and its value are stepped over.
            let after_key = crawl(rest, |_, _| {})?;
            rest = crawl(after_key, |_, _| {})?;
        }
    }
}

struct KindSeed<'a> {
    /// Set as soon as a `$dbk` key is read, before its value is.
    names_kind: &'a mut bool,
}

impl<'de> DeserializeSeed<'de> for KindSeed<'_> {
    type Value = Fields;

    fn deserialize<D>(self, deserializer: D) -> std::result::Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(KindVisitor {
            names_kind: self.names_kind,
        })
    }
}

struct KindVisitor<'a> {
    names_kind: &'a mut bool,
}

impl<'de> Visitor<'de> for KindVisitor<'_> {
    type Value = Fields;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a backup record")
    }

    fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut fields = Fields::default();
        while let Some(key) = map.next_key::<String>()? {
            if key == crate::record::KIND_KEY {
                *self.names_kind = true;
                if fields.kind.is_some() {
                    return Err(de::Error::custom("a record holds two $dbk keys"));
                }
                let value: String = map.next_value()?;
                fields.kind = Some(match value.as_str() {
                    HEADER => Kind::Known(HEADER),
                    DOC => Kind::Known(DOC),
                    COLL => Kind::Known(COLL),
                    STATE => Kind::Known(STATE),
                    TRAILER => Kind::Known(TRAILER),
                    other => Kind::Unknown(other.to_string()),
                });
                continue;
            }
            // Skipped without being built, and read as DAG-CBOR: a block that
            // names a kind is a record, so a field that is not DAG-CBOR is
            // damage rather than a field this walk passes over.
            map.next_value::<StrictIgnored>()?;
        }
        Ok(fields)
    }
}

/// The state sub-kind a map names: its `kind` value, text only.
struct SubkindSeed;

impl<'de> DeserializeSeed<'de> for SubkindSeed {
    type Value = Option<String>;

    fn deserialize<D>(self, deserializer: D) -> std::result::Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(SubkindVisitor)
    }
}

struct SubkindVisitor;

impl<'de> Visitor<'de> for SubkindVisitor {
    type Value = Option<String>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a state record")
    }

    fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut subkind: Option<String> = None;
        while let Some(key) = map.next_key::<String>()? {
            if key != STATE_KIND_KEY {
                map.next_value::<StrictIgnored>()?;
                continue;
            }
            if subkind.is_some() {
                return Err(de::Error::custom("a state record holds two kind keys"));
            }
            // A state record's sub-kind is text: any other value cannot name
            // one, so the record is damaged rather than read with no sub-kind.
            subkind = Some(map.next_value()?);
        }
        Ok(subkind)
    }
}

/// One DAG-CBOR value skipped without being built.
///
/// serde's `IgnoredAny` goes through the decoder's own skip, which accepts
/// indefinite lengths and heads DAG-CBOR forbids; this goes through the decoder's
/// `deserialize_any` at every level instead, so the strict checks run on the field
/// and on everything inside it while nothing is built or kept.
struct StrictIgnored;

impl<'de> Deserialize<'de> for StrictIgnored {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(StrictIgnoredVisitor)
    }
}

struct StrictIgnoredVisitor;

impl<'de> Visitor<'de> for StrictIgnoredVisitor {
    type Value = StrictIgnored;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a DAG-CBOR value")
    }

    fn visit_bool<E>(self, _: bool) -> std::result::Result<Self::Value, E> {
        Ok(StrictIgnored)
    }

    fn visit_i64<E>(self, _: i64) -> std::result::Result<Self::Value, E> {
        Ok(StrictIgnored)
    }

    fn visit_i128<E>(self, _: i128) -> std::result::Result<Self::Value, E> {
        Ok(StrictIgnored)
    }

    fn visit_u64<E>(self, _: u64) -> std::result::Result<Self::Value, E> {
        Ok(StrictIgnored)
    }

    fn visit_u128<E>(self, _: u128) -> std::result::Result<Self::Value, E> {
        Ok(StrictIgnored)
    }

    fn visit_f64<E>(self, _: f64) -> std::result::Result<Self::Value, E> {
        Ok(StrictIgnored)
    }

    fn visit_str<E>(self, _: &str) -> std::result::Result<Self::Value, E> {
        Ok(StrictIgnored)
    }

    fn visit_bytes<E>(self, _: &[u8]) -> std::result::Result<Self::Value, E> {
        Ok(StrictIgnored)
    }

    fn visit_byte_buf<E>(self, _: Vec<u8>) -> std::result::Result<Self::Value, E> {
        Ok(StrictIgnored)
    }

    fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
        Ok(StrictIgnored)
    }

    fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
        Ok(StrictIgnored)
    }

    fn visit_newtype_struct<D>(self, deserializer: D) -> std::result::Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        // A tag's item: the bytes after a tag 42's `0x00` prefix, which the
        // decoder checks for that prefix and a non-empty rest before the visitor
        // sees them.
        StrictIgnored::deserialize(deserializer)
    }

    fn visit_seq<A>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        while seq.next_element::<StrictIgnored>()?.is_some() {}
        Ok(StrictIgnored)
    }

    fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while map.next_entry::<StrictIgnored, StrictIgnored>()?.is_some() {}
        Ok(StrictIgnored)
    }
}
