//! Local document values: each field a part with a stable ID, the kind of CRDT
//! state it holds, its priority and the state's bytes.
//!
//! This format is separate from the canonical CBOR used for blocks and DocIDs.
//! What a part's bytes mean, and how two parts merge, is up to the
//! [`FieldCrdt`](crate::FieldCrdt) that stores its kind ([`PartCrdts`]).
use std::collections::BTreeMap;
use std::sync::Arc;

use document::{Document, Error, NormalValue};
use schema::{CollectionVersion, CrdtName};

use crate::field::PartCrdts;

const MAGIC: &[u8; 4] = b"DFV\x01";

/// The kind of state a part holds, stored as its tag byte. A custom type's
/// part stores its name after the tag, so the value finds its type without
/// the field's definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Lww,
    Int64,
    Float32,
    Float64,
    Text,
    Json,
    /// The state of the custom CRDT type of that name.
    Custom(CrdtName),
}

const CUSTOM_TAG: u8 = 6;

impl ValueKind {
    fn tag(self) -> u8 {
        match self {
            ValueKind::Lww => 0,
            ValueKind::Int64 => 1,
            ValueKind::Float32 => 2,
            ValueKind::Float64 => 3,
            ValueKind::Text => 4,
            ValueKind::Json => 5,
            ValueKind::Custom(_) => CUSTOM_TAG,
        }
    }

    /// The tag, then a custom type's name: one byte of length and the name.
    fn encode(self, bytes: &mut Vec<u8>) {
        bytes.push(self.tag());
        if let ValueKind::Custom(name) = self {
            bytes.push(name.as_str().len() as u8);
            bytes.extend_from_slice(name.as_str().as_bytes());
        }
    }

    fn encoded_len(self) -> usize {
        match self {
            ValueKind::Custom(name) => 2 + name.as_str().len(),
            _ => 1,
        }
    }

    fn decode(input: &mut &[u8]) -> Option<Self> {
        Some(match take(input, 1)?[0] {
            0 => ValueKind::Lww,
            1 => ValueKind::Int64,
            2 => ValueKind::Float32,
            3 => ValueKind::Float64,
            4 => ValueKind::Text,
            5 => ValueKind::Json,
            CUSTOM_TAG => {
                let length = usize::from(take(input, 1)?[0]);
                let name = std::str::from_utf8(take(input, length)?).ok()?;
                ValueKind::Custom(CrdtName::new(name).ok()?)
            }
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredField {
    pub name: String,
    pub kind: ValueKind,
    pub priority: u64,
    pub value: Vec<u8>,
}

impl StoredField {
    pub fn materialize<R>(&self, crdts: &R) -> Option<NormalValue>
    where
        R: PartCrdts + ?Sized,
    {
        self.part().materialize(crdts)
    }

    pub fn part(&self) -> Part<'_> {
        Part {
            name: &self.name,
            kind: self.kind,
            priority: self.priority,
            value: &self.value,
        }
    }
}

/// One field as a document value stores it, borrowed: what
/// [`StoredDocument::encode`] writes for each of its fields.
#[derive(Debug, Clone, Copy)]
pub struct Part<'a> {
    pub name: &'a str,
    pub kind: ValueKind,
    pub priority: u64,
    pub value: &'a [u8],
}

/// A merge already knows the field. Whole-document reads only need to
/// look it up if a leading null leaves an array's kind ambiguous.
pub enum PartSchema<'a> {
    Field(&'a schema::FieldDescription),
    Collection(&'a CollectionVersion),
}

impl Part<'_> {
    /// Whether the part's bytes are a state of its kind. A custom kind's
    /// bytes are the type's own, checked when the node's type reads them.
    fn is_valid(self) -> bool {
        crate::field::native_part(self.kind).is_none_or(|native| native.state_is_valid(self))
    }

    /// The value the part reads as, or `None` when its bytes are not a state
    /// of its kind.
    pub fn materialize<R>(self, crdts: &R) -> Option<NormalValue>
    where
        R: PartCrdts + ?Sized,
    {
        crdts.part_crdt(self.kind).materialize(self)
    }

    /// Preserve the untyped reader's representation except where a leading
    /// null hides the element kind. Older parts may not satisfy today's schema;
    /// in that case retain the readable value rather than losing the document.
    pub fn materialize_for(
        self,
        crdt: &dyn crate::FieldCrdt,
        schema: PartSchema<'_>,
    ) -> Option<NormalValue> {
        let value = crdt.materialize(self)?;
        // A nullable integer list may also be a legacy spelling of a
        // nullable float list. Preserve the declared projection in that case.
        let leading_null = match &value {
            NormalValue::JsonArray(items) => items.first().is_some_and(serde_json::Value::is_null),
            NormalValue::NillableIntElementArray(items) => {
                items.first().is_some_and(Option::is_none)
            }
            _ => false,
        };
        if self.kind == ValueKind::Lww && leading_null {
            let field = match schema {
                PartSchema::Field(field) => Some(field),
                PartSchema::Collection(collection) => collection.field_by_name(self.name),
            };
            if let Some(field) =
                field.filter(|field| matches!(field.kind, schema::FieldKind::ScalarArray(_)))
            {
                if matches!(value, NormalValue::NillableIntElementArray(_))
                    && field.kind == schema::FieldKind::nillable_int_array()
                {
                    return Some(value);
                }
                return Some(crdt.decode(field, self.value).unwrap_or(value));
            }
        }
        Some(value)
    }

    /// Whether the part reads as a value in a document: its kind is one the
    /// node has, and its state is not a nil. An empty state, and a legacy CBOR
    /// null in a kind that reads CBOR, are nils without decoding the state. A
    /// JSON state is a frontier, and one whose edits delete the root is a nil
    /// too, which only reading it shows. A custom kind's state is read by its
    /// CRDT, since its nonempty state can materialize to a nil as well.
    pub fn reads_as_value<R>(self, crdts: &R) -> bool
    where
        R: PartCrdts + ?Sized,
    {
        let Some(crdt) = crdts.part_crdt(self.kind).registered() else {
            return false;
        };
        if self.value.is_empty() {
            return false;
        }
        match self.kind {
            ValueKind::Lww | ValueKind::Text => self.value != [0xf6],
            ValueKind::Json | ValueKind::Custom(_) => {
                !matches!(crdt.materialize(self), Some(value) if value.is_nil())
            }
            _ => true,
        }
    }

    /// The part as an owned field, its bytes copied.
    pub fn to_field(self) -> StoredField {
        StoredField {
            name: self.name.to_owned(),
            kind: self.kind,
            priority: self.priority,
            value: self.value.to_vec(),
        }
    }

    /// The part as an owned state for operand parts of `incoming` bytes to
    /// merge into. A custom type may grow its state in place, so its copy
    /// has room for them; a native type's merge puts a new buffer in place
    /// of its state, so its copy has none.
    pub fn to_merge_state(self, incoming: usize) -> StoredField {
        let room = match self.kind {
            ValueKind::Custom(_) => incoming,
            _ => 0,
        };
        let mut value = Vec::with_capacity(self.value.len() + room);
        value.extend_from_slice(self.value);
        StoredField {
            name: self.name.to_owned(),
            kind: self.kind,
            priority: self.priority,
            value,
        }
    }
}

/// A document value read in place: each part borrows the stored bytes, so a
/// reader copies only the parts it keeps.
#[derive(Debug, Default, Clone)]
pub struct StoredParts<'a> {
    pub fields: BTreeMap<u32, Part<'a>>,
}

impl<'a> StoredParts<'a> {
    pub fn decode(bytes: &'a [u8]) -> Option<Self> {
        Self::decode_inner(bytes, true)
    }

    fn decode_inner(bytes: &'a [u8], validate_values: bool) -> Option<Self> {
        let mut input = bytes.strip_prefix(MAGIC)?;
        let count = u32::from_be_bytes(take(&mut input, 4)?.try_into().ok()?) as usize;
        // Every field has at least 21 bytes of header. Never allocate from an
        // unchecked on-disk count, and never accept duplicate IDs or names.
        if count > input.len() / 21 {
            return None;
        }
        let mut fields = BTreeMap::new();
        for _ in 0..count {
            let id = u32::from_be_bytes(take(&mut input, 4)?.try_into().ok()?);
            let kind = ValueKind::decode(&mut input)?;
            let priority = u64::from_be_bytes(take(&mut input, 8)?.try_into().ok()?);
            let name = std::str::from_utf8(take_sized(&mut input)?).ok()?;
            let part = Part {
                name,
                kind,
                priority,
                value: take_sized(&mut input)?,
            };
            if name.is_empty()
                || (validate_values && !part.is_valid())
                || fields.insert(id, part).is_some()
            {
                return None;
            }
        }
        let mut names: Vec<_> = fields.values().map(|part| part.name).collect();
        names.sort_unstable();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            return None;
        }
        input.is_empty().then_some(Self { fields })
    }

    /// Whether `part` at `id` names its field as this value does, so an
    /// operand holding it applies here: the part this value holds at `id`
    /// has the same name and kind, or, with none there, no part has the name.
    pub fn admits(&self, id: u32, part: Part<'_>) -> bool {
        match self.fields.get(&id) {
            Some(stored) => stored.name == part.name && stored.kind == part.kind,
            None => self.fields.values().all(|stored| stored.name != part.name),
        }
    }

    pub fn materialize<C, R>(&self, collection: C, crdts: &R) -> Option<Document>
    where
        C: Into<Arc<CollectionVersion>>,
        R: PartCrdts + ?Sized,
    {
        materialize(self.fields.values().copied(), collection, crdts)
    }

    /// [`materialize`](Self::materialize), decoding only the fields `keep`
    /// accepts. The fields it leaves are counted on the document
    /// ([`Document::unread_fields`]) when they would have read as a value.
    pub fn materialize_where<C, R, K>(&self, collection: C, crdts: &R, keep: K) -> Option<Document>
    where
        C: Into<Arc<CollectionVersion>>,
        R: PartCrdts + ?Sized,
        K: KeepField,
    {
        let mut unread = 0;
        let mut doc = materialize(
            self.fields.values().copied().filter(|part| {
                let kept = keep(part.name);
                if !kept && part.reads_as_value(crdts) {
                    unread += 1;
                }
                kept
            }),
            collection,
            crdts,
        )?;
        doc.set_unread_fields(unread);
        Some(doc)
    }

    /// The value as an owned document, every part's bytes copied.
    pub fn to_document(&self) -> StoredDocument {
        StoredDocument {
            fields: self
                .fields
                .iter()
                .map(|(id, part)| (*id, part.to_field()))
                .collect(),
        }
    }
}

/// The document `parts` read as: a part of a custom type the node lacks
/// stays stored, unread, since the node's queries do not have its field.
fn materialize<'a, C, R>(
    parts: impl Iterator<Item = Part<'a>>,
    collection: C,
    crdts: &R,
) -> Option<Document>
where
    C: Into<Arc<CollectionVersion>>,
    R: PartCrdts + ?Sized,
{
    let mut doc = Document::new(collection);
    for part in parts {
        let Some(crdt) = crdts.part_crdt(part.kind).registered() else {
            continue;
        };
        let value = part.materialize_for(crdt, PartSchema::Collection(doc.collection()))?;
        if !value.is_nil() {
            doc.load(part.name.to_owned(), value);
        }
    }
    doc.clean();
    Some(doc)
}

/// `prefix`, then the document value of `parts`: what
/// [`StoredDocument::encode_after`] writes for a document of those fields,
/// without building one. `None` where a document of them cannot be stored:
/// an ID out of ascending order or repeated, an empty or repeated name, or a
/// value its kind cannot hold.
pub fn encode_parts<'a>(
    prefix: &[u8],
    parts: impl Iterator<Item = (u32, Part<'a>)> + Clone,
) -> Option<Vec<u8>> {
    let (count, size) = parts
        .clone()
        .fold((0usize, 0usize), |(count, size), (_, part)| {
            (
                count + 1,
                size + 20 + part.kind.encoded_len() + part.name.len() + part.value.len(),
            )
        });
    let mut bytes = Vec::with_capacity(prefix.len() + MAGIC.len() + 4 + size);
    bytes.extend_from_slice(prefix);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&u32::try_from(count).ok()?.to_be_bytes());
    // One field cannot repeat a name, so only a document of several sorts them.
    let mut names = Vec::with_capacity(if count > 1 { count } else { 0 });
    let mut previous = None;
    for (id, part) in parts {
        if previous.is_some_and(|previous| previous >= id)
            || part.name.is_empty()
            || !part.is_valid()
        {
            return None;
        }
        previous = Some(id);
        if count > 1 {
            names.push(part.name);
        }
        bytes.extend_from_slice(&id.to_be_bytes());
        part.kind.encode(&mut bytes);
        bytes.extend_from_slice(&part.priority.to_be_bytes());
        for value in [part.name.as_bytes(), part.value] {
            bytes.extend_from_slice(&u32::try_from(value.len()).ok()?.to_be_bytes());
            bytes.extend_from_slice(value);
        }
    }
    names.sort_unstable();
    if names.windows(2).any(|pair| pair[0] == pair[1]) {
        return None;
    }
    Some(bytes)
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StoredDocument {
    pub fields: BTreeMap<u32, StoredField>,
}

impl StoredDocument {
    pub fn encode(&self) -> Option<Vec<u8>> {
        self.encode_after(&[])
    }

    /// `prefix`, then what [`encode`](Self::encode) writes, in one allocation.
    pub fn encode_after(&self, prefix: &[u8]) -> Option<Vec<u8>> {
        encode_parts(
            prefix,
            self.fields.iter().map(|(id, field)| (*id, field.part())),
        )
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        StoredParts::decode(bytes).map(|parts| parts.to_document())
    }

    /// Whether `bytes` are in this format rather than a whole CBOR value
    /// written before it existed. Checks the leading tag only.
    pub fn is_field_format(bytes: &[u8]) -> bool {
        bytes.starts_with(MAGIC)
    }

    pub fn materialize<C, R>(&self, collection: C, crdts: &R) -> Option<Document>
    where
        C: Into<Arc<CollectionVersion>>,
        R: PartCrdts + ?Sized,
    {
        materialize(
            self.fields.values().map(StoredField::part),
            collection,
            crdts,
        )
    }

    /// Apply one operand in commit order: each part merges into the part of
    /// the same ID, or into its kind's starting state when the value lacks
    /// it. The result is a stored value, so a tagged part settles
    /// ([`TaggedCrdt::settle`](crate::field::TaggedCrdt::settle)). Callers
    /// put a fresh value instead when the schema version changes; IDs and
    /// names cannot be repurposed.
    pub fn apply<R>(&mut self, operand: Self, crdts: &R) -> Option<()>
    where
        R: PartCrdts + ?Sized,
    {
        let ids: Vec<u32> = operand.fields.keys().copied().collect();
        self.fold(operand, crdts)?;
        for id in ids {
            let part = self.fields.get_mut(&id)?;
            if let Some(tagged) = crdts.part_crdt(part.kind).tagged() {
                tagged.settle(part)?;
            }
        }
        Some(())
    }

    /// Fold a later operand into this one, leaving an operand for a value
    /// not known yet: as [`apply`](Self::apply), but a tagged part keeps what
    /// it removes from that value.
    pub fn fold<R>(&mut self, operand: Self, crdts: &R) -> Option<()>
    where
        R: PartCrdts + ?Sized,
    {
        for (id, incoming) in operand.fields {
            if !self.fields.contains_key(&id)
                && self
                    .fields
                    .values()
                    .any(|field| field.name == incoming.name)
            {
                return None;
            }
            let current = self.fields.entry(id).or_insert_with(|| StoredField {
                name: incoming.name.clone(),
                kind: incoming.kind,
                priority: 0,
                value: Vec::new(),
            });
            if current.kind != incoming.kind || current.name != incoming.name {
                return None;
            }
            crdts.part_crdt(incoming.kind).merge(current, incoming)?;
        }
        Some(())
    }
}

fn take<'a>(input: &mut &'a [u8], length: usize) -> Option<&'a [u8]> {
    let (head, tail) = input.split_at_checked(length)?;
    *input = tail;
    Some(head)
}
fn take_sized<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = u32::from_be_bytes(take(input, 4)?.try_into().ok()?) as usize;
    take(input, length)
}

/// One field's value from a local stored value, in this format or as the whole
/// CBOR value written before it existed.
///
/// Only the named part is materialized: reading a document for one field must
/// not decode every other, and a caller that wants a single value -- a vector
/// index re-ranking a candidate -- pays for one field rather than a document.
/// `None` when the value holds no such field, or holds it as nothing.
pub fn field_from_storage<R>(
    bytes: &[u8],
    field: &str,
    crdts: &R,
) -> crate::Result<Option<NormalValue>>
where
    R: PartCrdts + ?Sized,
{
    if StoredDocument::is_field_format(bytes) {
        let parts = StoredParts::decode_inner(bytes, false)
            .ok_or_else(|| Error::CborDecode("invalid local document value".into()))?;
        let Some(part) = parts.fields.into_values().find(|part| part.name == field) else {
            return Ok(None);
        };
        // A part of a type the node lacks stays unread, as in a whole document.
        if crdts.part_crdt(part.kind).registered().is_none() {
            return Ok(None);
        }
        let value = part
            .materialize(crdts)
            .ok_or_else(|| Error::CborDecode("invalid local document value".into()))?;
        return Ok((!value.is_nil()).then_some(value));
    }
    let ciborium::Value::Map(entries) =
        ciborium::from_reader(bytes).map_err(|error| Error::CborDecode(error.to_string()))?
    else {
        return Ok(None);
    };
    for (key, value) in entries {
        if key.as_text() == Some(field) {
            let value = document::encoding::cbor_to_normal_value(value)?;
            return Ok((!value.is_nil()).then_some(value));
        }
    }
    Ok(None)
}

/// A document from its local stored value, in this format or as the whole
/// CBOR value written before it existed. The wire CBOR decoder is unchanged.
pub fn document_from_storage<C, R>(
    bytes: &[u8],
    collection: C,
    crdts: &R,
) -> crate::Result<Document>
where
    C: Into<Arc<CollectionVersion>>,
    R: PartCrdts + ?Sized,
{
    (if StoredDocument::is_field_format(bytes) {
        StoredParts::decode_inner(bytes, false)
            .and_then(|parts| parts.materialize(collection, crdts))
            .ok_or_else(|| Error::CborDecode("invalid local document value".into()))
    } else {
        Document::from_cbor(bytes, collection)
    })
    .map_err(Into::into)
}

/// Decides, from a field's name, whether a projected read decodes it.
pub trait KeepField: Fn(&str) -> bool {}

impl<F> KeepField for F where F: Fn(&str) -> bool {}

/// [`document_from_storage`] decoding only the fields `keep` accepts, when
/// given. A legacy whole-CBOR value is always read whole.
pub fn document_from_storage_projected<C, R, K>(
    bytes: &[u8],
    collection: C,
    crdts: &R,
    keep: Option<K>,
) -> crate::Result<Document>
where
    C: Into<Arc<CollectionVersion>>,
    R: PartCrdts + ?Sized,
    K: KeepField,
{
    let Some(keep) = keep else {
        return document_from_storage(bytes, collection, crdts);
    };
    (if StoredDocument::is_field_format(bytes) {
        StoredParts::decode_inner(bytes, false)
            .and_then(|parts| parts.materialize_where(collection, crdts, keep))
            .ok_or_else(|| Error::CborDecode("invalid local document value".into()))
    } else {
        Document::from_cbor(bytes, collection)
    })
    .map_err(Into::into)
}
