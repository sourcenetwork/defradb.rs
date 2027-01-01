//! Document mapping for query result field positioning

use base64::Engine;
use rapidhash::{RapidHashMap, RapidHashSet};

use serde_json::Value as JsonValue;

use crate::doc::Doc;
use crate::error::{BlobRefusal, Result};
use crate::mapper::{BlobMember, BlobSelection, BlobSlice, NamedMember};

/// Index of the DocID field in a document (always first)
pub const DOC_ID_FIELD_INDEX: usize = 0;

/// The key of the value's source a `handle` read answers.
pub(crate) const HANDLE: &str = "handle";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRead {
    pub hash: bool,
    pub size: bool,
    pub local: bool,
    pub bytes: Option<BlobBytes>,
    /// The `Collection.field` an error names; the value alone cannot say it.
    pub label: String,
    /// `0` caps nothing.
    pub cap: u64,
    pub handle: bool,
    /// The members answered under another name, and `__typename`.
    pub named: Vec<NamedMember>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobBytes {
    Whole,
    Slice(BlobSlice),
}

impl BlobRead {
    pub fn of(blob: &BlobSelection, collection: &str) -> Self {
        Self {
            hash: blob.hash,
            size: blob.size,
            local: blob.local,
            bytes: blob
                .slice
                .map(BlobBytes::Slice)
                .or_else(|| blob.bytes.then_some(BlobBytes::Whole)),
            label: format!("{}.{}", collection, blob.field.name),
            cap: blob.cap,
            handle: blob.handle,
            named: blob.named.clone(),
        }
    }

    /// This read, of `member` alone.
    fn only(&self, member: BlobMember) -> Self {
        Self {
            hash: member == BlobMember::Hash,
            size: member == BlobMember::Size,
            local: member == BlobMember::Local,
            bytes: match member {
                BlobMember::Bytes(bytes) => Some(bytes),
                _ => None,
            },
            label: self.label.clone(),
            cap: self.cap,
            handle: false,
            named: Vec::new(),
        }
    }

    /// The parser knows the field, not its collection; the planner relabels it.
    pub fn of_field_only(blob: &BlobSelection) -> Self {
        Self {
            label: blob.field.name.clone(),
            ..Self::of(blob, "")
        }
    }
}

/// A key that should be rendered into the document output
#[derive(Debug, Clone, PartialEq)]
pub struct RenderKey {
    /// The field index to be rendered
    pub index: usize,
    /// The key by which the field contents should be rendered
    pub key: String,
    pub blob: Option<BlobRead>,
}

impl RenderKey {
    pub fn new(index: usize, key: impl Into<String>) -> Self {
        Self {
            index,
            key: key.into(),
            blob: None,
        }
    }

    pub fn with_blob(index: usize, key: impl Into<String>, blob: BlobRead) -> Self {
        Self {
            index,
            key: key.into(),
            blob: Some(blob),
        }
    }
}

/// Type information for the object (for polymorphic queries)
#[derive(Debug, Clone, PartialEq)]
struct TypeInfo {
    /// The index at which the type name is held
    index: usize,
    /// The name of the host type
    name: String,
}

/// Document mapping for query results.
///
/// Maps field names to indexes in the document's fields array,
/// tracks which fields to render, and manages child mappings for nested objects.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DocumentMapping {
    /// Type information for the object (if provided)
    type_info: Option<TypeInfo>,

    /// The set of fields that should be rendered.
    ///
    /// Fields not in this collection will not be rendered to the consumer.
    pub render_keys: Vec<RenderKey>,

    /// Only set for a scalar projection whose JSON columns are output only.
    pub(crate) defer_json_errors: bool,

    /// The set of fields available using this mapping.
    ///
    /// If a field-name is not in this collection, it essentially doesn't exist.
    /// Multiple fields may exist for any given name (e.g., aliases).
    indexes_by_name: RapidHashMap<String, Vec<usize>>,

    /// Fields only a similarity search reads, to score the row: no render key,
    /// filter, ordering, grouping or aggregate reads them. Their values never
    /// reach the output, so they need not be in the shape a render shows.
    scoring_only: RapidHashSet<usize>,

    /// The next index available for use (also = number of fields)
    next_index: usize,

    /// Child mappings for nested objects.
    ///
    /// Indexes correspond to field indexes. None if the field is unmappable.
    pub child_mappings: Vec<Option<Box<DocumentMapping>>>,

    /// The fields whose value is a Blob, which a filter compares by identity.
    blob_fields: RapidHashSet<String>,
}

impl DocumentMapping {
    /// Create a new empty document mapping
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the next available index (also the number of fields)
    pub fn next_index(&self) -> usize {
        self.next_index
    }

    /// Get the number of fields in this mapping
    pub fn field_count(&self) -> usize {
        self.next_index
    }

    /// Add a field index with the given name
    pub fn add(&mut self, index: usize, name: impl Into<String>) {
        let name = name.into();
        self.indexes_by_name.entry(name).or_default().push(index);
        if index >= self.next_index {
            self.next_index = index + 1;
        }
    }

    /// Get the first index for a field name, if it exists
    pub fn first_index_of_name(&self, name: &str) -> Option<usize> {
        self.indexes_by_name
            .get(name)
            .and_then(|v| v.first().copied())
    }

    /// The names of the fields a plan reads from a stored document: the only
    /// ones a document read for this mapping puts in a row.
    pub fn field_projection(&self) -> crate::fetcher::FieldProjection {
        std::sync::Arc::new(self.indexes_by_name.keys().cloned().collect())
    }

    /// Record that only a similarity search reads the field at `index`.
    pub fn mark_scoring_only(&mut self, index: usize) {
        self.scoring_only.insert(index);
    }

    /// Whether only a similarity search reads the field at `index`.
    pub fn is_scoring_only(&self, index: usize) -> bool {
        self.scoring_only.contains(&index)
    }

    /// Get all indexes for a field name
    pub fn indexes_of_name(&self, name: &str) -> Option<&[usize]> {
        self.indexes_by_name.get(name).map(|v| v.as_slice())
    }

    /// Check if a field name exists in the mapping
    pub fn has_field(&self, name: &str) -> bool {
        self.indexes_by_name.contains_key(name)
    }

    /// Add a schema field at its index, marked when a filter compares it by
    /// identity. Every builder adds schema fields through here, so none can
    /// drop the marking.
    pub fn add_schema_field(&mut self, index: usize, field: &schema::FieldDescription) {
        self.add(index, &field.name);
        if field.kind.is_blob() {
            self.add_blob_field(&field.name);
        }
    }

    /// Add the field `name` of `collection` at `index`. A builder that holds a
    /// field name rather than its description comes here, so a Blob is decided
    /// the same way the schema decides it.
    pub fn add_schema_field_named(
        &mut self,
        collection: &schema::CollectionVersion,
        index: usize,
        name: &str,
    ) {
        match collection.field_by_name(name) {
            Some(field) => self.add_schema_field(index, field),
            None => self.add(index, name),
        }
    }

    /// Record that `name`'s value is a Blob.
    pub fn add_blob_field(&mut self, name: impl Into<String>) {
        self.blob_fields.insert(name.into());
    }

    /// Whether `name`'s value is a Blob, which a filter compares by identity.
    pub fn is_blob_field(&self, name: &str) -> bool {
        self.blob_fields.contains(name)
    }

    /// Add a render key for the given index
    pub fn add_render_key(&mut self, index: usize, key: impl Into<String>) {
        self.render_keys.push(RenderKey::new(index, key));
    }

    pub fn add_blob_render_key(&mut self, index: usize, key: impl Into<String>, blob: BlobRead) {
        self.render_keys
            .push(RenderKey::with_blob(index, key, blob));
    }

    /// Copy `render_key` onto `index`, keeping the projection it carries.
    pub fn add_render_key_copy(&mut self, index: usize, render_key: &RenderKey) {
        self.render_keys.push(RenderKey {
            index,
            key: render_key.key.clone(),
            blob: render_key.blob.clone(),
        });
    }
}

/// The byte span `read` asks of a `size`-byte value, or the refusal that
/// answers it before any piece is read. `None` when no bytes are selected.
pub fn blob_read_span(
    size: u64,
    read: &BlobRead,
) -> std::result::Result<Option<(u64, u64)>, BlobRefusal> {
    match read.bytes {
        None => Ok(None),
        Some(BlobBytes::Whole) => {
            if read.cap != 0 && size > read.cap {
                return Err(BlobRefusal::OverCap {
                    field: read.label.clone(),
                    size,
                    cap: read.cap,
                });
            }
            Ok(Some((0, size)))
        }
        Some(BlobBytes::Slice(slice)) => {
            let offset = match u64::try_from(slice.offset) {
                Ok(offset) => offset,
                Err(_) => {
                    return Err(BlobRefusal::OffsetNegative {
                        field: read.label.clone(),
                        offset: slice.offset,
                    });
                }
            };
            let length = match slice.length.map(u64::try_from).transpose() {
                Ok(length) => length,
                Err(_) => {
                    return Err(BlobRefusal::LengthNegative {
                        field: read.label.clone(),
                        length: slice.length.unwrap_or_default(),
                    });
                }
            };
            if offset >= size {
                return Err(BlobRefusal::OffsetPastEnd {
                    field: read.label.clone(),
                    offset,
                    size,
                });
            }
            let end = match length {
                Some(length) => offset.saturating_add(length).min(size),
                None => size,
            };
            if read.cap != 0 && end - offset > read.cap {
                return Err(BlobRefusal::OverCap {
                    field: read.label.clone(),
                    size: end - offset,
                    cap: read.cap,
                });
            }
            Ok(Some((offset, end)))
        }
    }
}

pub fn project_blob_partial(
    value: &JsonValue,
    read: &BlobRead,
    doc_id: Option<&str>,
) -> (JsonValue, Option<BlobRefusal>) {
    let (mut projected, mut refusal) = project_members(value, read, doc_id);
    if let Some(answer) = projected.as_object_mut() {
        for NamedMember { name, member } in &read.named {
            let own = member.field_name();
            if *member == BlobMember::TypeName {
                answer.insert(name.clone(), JsonValue::String("Blob".to_string()));
                continue;
            }
            let (mut alone, refused) = project_members(value, &read.only(*member), doc_id);
            refusal = refusal.or(refused);
            if let Some(value) = alone.as_object_mut().and_then(|alone| alone.remove(own)) {
                answer.insert(name.clone(), value);
            }
        }
    }
    (projected, refusal)
}

fn project_members(
    value: &JsonValue,
    read: &BlobRead,
    doc_id: Option<&str>,
) -> (JsonValue, Option<BlobRefusal>) {
    // The rows an older version kept for a view hold a Blob as its text.
    let from_text = value.as_str().map(document::encoding::blob_text_to_json);
    let Some(source) = from_text.as_ref().unwrap_or(value).as_object() else {
        return (JsonValue::Null, None);
    };
    let length = blob_length(source);
    let size = length.unwrap_or(0);
    let mut obj = serde_json::Map::new();
    if read.hash {
        obj.insert(
            "hash".to_string(),
            source.get("hash").cloned().unwrap_or(JsonValue::Null),
        );
    }
    if read.size {
        obj.insert(
            "size".to_string(),
            source.get("size").cloned().unwrap_or(JsonValue::Null),
        );
    }
    if read.handle {
        obj.insert(HANDLE.to_string(), JsonValue::Object(source.clone()));
        return (JsonValue::Object(obj), None);
    }
    if read.local {
        match held_local(source, read, length, doc_id) {
            Ok(local) => {
                obj.insert("local".to_string(), local);
            }
            Err(error) => return (JsonValue::Object(obj), Some(error)),
        }
    }
    let refuse = |error: BlobRefusal| (JsonValue::Object(obj.clone()), Some(error));
    // The view's source refused these bytes and has reported it.
    if source.get("bytes").is_some_and(JsonValue::is_null) {
        return (JsonValue::Object(obj), None);
    }
    // A view may hold neither the bytes nor the size. That is no empty value.
    if read.bytes.is_some() && length.is_none() && !source.contains_key("bytes") {
        return refuse(BlobRefusal::BytesInPieces {
            field: read.label.clone(),
        });
    }
    let span = match blob_read_span(size, read) {
        Ok(span) => span,
        Err(error) => return refuse(error),
    };
    if let Some((start, end)) = span {
        match held_bytes(source, read, start, end, doc_id) {
            Ok(bytes) => {
                obj.insert("bytes".to_string(), bytes);
            }
            Err(error) => return refuse(error),
        }
    }
    (JsonValue::Object(obj), None)
}

pub fn project_blob(value: &JsonValue, read: &BlobRead) -> Result<JsonValue> {
    match project_blob_partial(value, read, None) {
        (_, Some(refusal)) => Err(refusal.into()),
        (projected, None) => Ok(projected),
    }
}

/// The `local` answer for a value: `true` inline, a question in pieces, or what a
/// view kept of it.
fn held_local(
    source: &serde_json::Map<String, JsonValue>,
    read: &BlobRead,
    length: Option<u64>,
    doc_id: Option<&str>,
) -> std::result::Result<JsonValue, BlobRefusal> {
    let in_pieces = || BlobRefusal::BytesInPieces {
        field: read.label.clone(),
    };
    if length == Some(0) || source.get("bytes").and_then(JsonValue::as_str).is_some() {
        return Ok(JsonValue::Bool(true));
    }
    // A view's source may have asked for either.
    let asked = ["bytes", "local"].map(|member| source.get(member));
    if let Some(local) = asked
        .into_iter()
        .flatten()
        .find_map(crate::document::local_of)
    {
        return Ok(local);
    }
    let cut = source.contains_key("pieces") || source.contains_key("sealed");
    if !cut {
        let kept = source.get("local").filter(|local| local.is_boolean());
        return Ok(kept.cloned().unwrap_or(JsonValue::Null));
    }
    let doc_id = doc_id.ok_or_else(in_pieces)?;
    if let Some(pieces) = source.get("pieces").and_then(JsonValue::as_str) {
        return Ok(crate::document::local_placeholder(
            doc_id,
            pieces,
            false,
            &read.label,
        ));
    }
    if let Some(sealed) = source.get("sealed").and_then(JsonValue::as_str) {
        return Ok(crate::document::local_placeholder(
            doc_id,
            sealed,
            true,
            &read.label,
        ));
    }
    Err(in_pieces())
}

/// `None` when a view kept neither the value's bytes nor its size.
fn blob_length(source: &serde_json::Map<String, JsonValue>) -> Option<u64> {
    if let Some(encoded) = source.get("bytes").and_then(JsonValue::as_str) {
        let padding = encoded
            .bytes()
            .rev()
            .take_while(|byte| *byte == b'=')
            .count();
        return Some((encoded.len() / 4 * 3).saturating_sub(padding) as u64);
    }
    source
        .get("bytes")
        .and_then(crate::document::deferred_len)
        .or_else(|| source.get("size").and_then(JsonValue::as_u64))
}

fn held_bytes(
    source: &serde_json::Map<String, JsonValue>,
    read: &BlobRead,
    start: u64,
    end: u64,
    doc_id: Option<&str>,
) -> std::result::Result<JsonValue, BlobRefusal> {
    let in_pieces = || BlobRefusal::BytesInPieces {
        field: read.label.clone(),
    };
    if start >= end {
        return Ok(JsonValue::String(String::new()));
    }
    if let Some(encoded) = source.get("bytes").and_then(JsonValue::as_str) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| in_pieces())?;
        let (start, end) = (start as usize, (end as usize).min(bytes.len()));
        return Ok(JsonValue::String(
            base64::engine::general_purpose::STANDARD.encode(&bytes[start.min(end)..end]),
        ));
    }
    if let Some(bytes) = source.get("bytes") {
        if let Some(sliced) = crate::document::slice_of(bytes, start, end) {
            return Ok(sliced);
        }
    }
    let doc_id = doc_id.ok_or_else(in_pieces)?;
    if let Some(pieces) = source.get("pieces").and_then(JsonValue::as_str) {
        return Ok(crate::document::placeholder(
            doc_id,
            pieces,
            false,
            start,
            end,
            &read.label,
        ));
    }
    if let Some(sealed) = source.get("sealed").and_then(JsonValue::as_str) {
        return Ok(crate::document::placeholder(
            doc_id,
            sealed,
            true,
            start,
            end,
            &read.label,
        ));
    }
    Err(in_pieces())
}

impl DocumentMapping {
    /// Iterate over all field name → index entries
    pub fn indexes_by_name_iter(&self) -> impl Iterator<Item = (&str, &[usize])> {
        self.indexes_by_name
            .iter()
            .map(|(name, indexes)| (name.as_str(), indexes.as_slice()))
    }

    /// Try to find the name of a field by its index
    pub fn try_find_name_from_index(&self, target_index: usize) -> Option<&str> {
        for (name, indexes) in &self.indexes_by_name {
            if indexes.contains(&target_index) {
                return Some(name);
            }
        }
        None
    }

    /// Try to find an index from a render key
    pub fn try_find_index_from_render_key(&self, key: &str) -> Option<usize> {
        self.render_keys
            .iter()
            .find(|rk| rk.key == key)
            .map(|rk| rk.index)
    }

    /// Set the type name for this mapping (for __typename field)
    pub fn set_type_name(&mut self, type_name: impl Into<String>) {
        let index = self.next_index;
        self.add(index, "__typename");
        self.type_info = Some(TypeInfo {
            index,
            name: type_name.into(),
        });
    }

    /// Get the type name if set
    pub fn type_name(&self) -> Option<&str> {
        self.type_info.as_ref().map(|ti| ti.name.as_str())
    }

    /// Set a child mapping at the given index
    pub fn set_child_at(&mut self, index: usize, child_mapping: DocumentMapping) {
        if index >= self.child_mappings.len() {
            self.child_mappings.resize(index + 1, None);
        }
        self.child_mappings[index] = Some(Box::new(child_mapping));
    }

    /// Get a child mapping at the given index
    pub fn child_at(&self, index: usize) -> Option<&DocumentMapping> {
        self.child_mappings
            .get(index)
            .and_then(|opt| opt.as_ref().map(|b| b.as_ref()))
    }

    /// Get a mutable reference to a child mapping at the given index
    pub fn child_at_mut(&mut self, index: usize) -> Option<&mut DocumentMapping> {
        self.child_mappings
            .get_mut(index)
            .and_then(|opt| opt.as_mut().map(|b| b.as_mut()))
    }

    /// Render a document to a JSON object using this mapping's render keys.
    ///
    /// Iterates over render_keys and extracts the corresponding values from the document
    /// to build a JSON object suitable for output.
    ///
    /// Missing fields are rendered as `null` to match GraphQL conventions and provide
    /// consistent output structure regardless of data presence.
    ///
    /// Special handling for `__typename`: if the type_info is set and the render_key
    /// matches the __typename index, the stored type name is used instead of looking
    /// up the value in the document.
    ///
    /// Special handling for `_deleted`: the deleted status is stored as a flag on the
    /// Doc struct, not in the fields array, so we use `doc.is_deleted()` to get the value.
    pub fn render_doc_to_json(&self, doc: &Doc) -> JsonValue {
        self.render_doc_to_json_with_refusals(doc, &mut Vec::new())
    }

    /// Render without projecting Blobs, for a value stored and projected again on read.
    pub fn render_doc_to_json_raw(&self, doc: &Doc) -> JsonValue {
        let mut raw = Self {
            render_keys: Vec::new(),
            ..self.clone_without_render()
        };
        raw.render_keys = self
            .render_keys
            .iter()
            .map(|key| RenderKey {
                blob: None,
                ..key.clone()
            })
            .collect();
        raw.render_doc_to_json(doc)
    }

    pub fn render_doc_to_json_with_refusals(
        &self,
        doc: &Doc,
        refusals: &mut Vec<BlobRefusal>,
    ) -> JsonValue {
        let mut obj = serde_json::Map::new();

        // Get the _deleted index if present in mapping
        let deleted_index = self.first_index_of_name("_deleted");

        for render_key in &self.render_keys {
            // Check for _deleted special handling - the deleted status is stored
            // as a flag on the Doc, not in the fields array
            let value = if Some(render_key.index) == deleted_index && render_key.key == "_deleted" {
                JsonValue::Bool(doc.is_deleted())
            } else if let Some(ref type_info) = self.type_info {
                // Check for __typename special handling
                if render_key.index == type_info.index {
                    // Return the stored type name for __typename
                    JsonValue::String(type_info.name.clone())
                } else {
                    doc.get(render_key.index)
                        .cloned()
                        .unwrap_or(JsonValue::Null)
                }
            } else {
                // Use null for missing fields to match GraphQL conventions
                doc.get(render_key.index)
                    .cloned()
                    .unwrap_or(JsonValue::Null)
            };
            let value = match &render_key.blob {
                Some(read) => {
                    let doc_id = doc.blob_doc_id();
                    let (projected, refusal) = project_blob_partial(&value, read, doc_id);
                    refusals.extend(refusal);
                    projected
                }
                None => value,
            };
            obj.insert(render_key.key.clone(), value);
        }
        JsonValue::Object(obj)
    }

    /// Render a relation's child, answering what it and its own joins refused.
    pub fn render_child_to_json(&self, child: &Doc) -> (JsonValue, Vec<BlobRefusal>) {
        let mut refusals = child.refusals().cloned().collect();
        let rendered = self.render_doc_to_json_with_refusals(child, &mut refusals);
        (rendered, refusals)
    }

    /// Clone without render keys (for subqueries)
    pub fn clone_without_render(&self) -> Self {
        let mut result = Self {
            type_info: self.type_info.clone(),
            render_keys: Vec::new(),
            defer_json_errors: false,
            indexes_by_name: self.indexes_by_name.clone(),
            scoring_only: RapidHashSet::default(),
            next_index: self.next_index,
            child_mappings: Vec::with_capacity(self.child_mappings.len()),
            blob_fields: self.blob_fields.clone(),
        };

        for child in &self.child_mappings {
            result
                .child_mappings
                .push(child.as_ref().map(|c| Box::new(c.clone_without_render())));
        }

        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::QueryError;

    #[test]
    fn test_new_mapping() {
        let mapping = DocumentMapping::new();
        assert_eq!(mapping.next_index(), 0);
        assert!(mapping.render_keys.is_empty());
    }

    #[test]
    fn test_add_field() {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping.add(2, "age");

        assert_eq!(mapping.next_index(), 3);
        assert_eq!(mapping.first_index_of_name("_docID"), Some(0));
        assert_eq!(mapping.first_index_of_name("name"), Some(1));
        assert_eq!(mapping.first_index_of_name("age"), Some(2));
        assert_eq!(mapping.first_index_of_name("unknown"), None);
    }

    #[test]
    fn test_multiple_indexes_same_name() {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping.add(2, "name"); // alias

        assert_eq!(mapping.indexes_of_name("name"), Some(&[1, 2][..]));
        assert_eq!(mapping.first_index_of_name("name"), Some(1));
    }

    #[test]
    fn test_find_name_from_index() {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");

        assert_eq!(mapping.try_find_name_from_index(0), Some("_docID"));
        assert_eq!(mapping.try_find_name_from_index(1), Some("name"));
        assert_eq!(mapping.try_find_name_from_index(99), None);
    }

    #[test]
    fn test_render_keys() {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping.render_keys.push(RenderKey::new(0, "_docID"));
        mapping.render_keys.push(RenderKey::new(1, "name"));

        assert_eq!(mapping.try_find_index_from_render_key("_docID"), Some(0));
        assert_eq!(mapping.try_find_index_from_render_key("name"), Some(1));
        assert_eq!(mapping.try_find_index_from_render_key("unknown"), None);
    }

    #[test]
    fn test_type_name() {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.set_type_name("User");

        assert_eq!(mapping.type_name(), Some("User"));
        assert!(mapping.has_field("__typename"));
    }

    #[test]
    fn test_child_mappings() {
        let mut parent = DocumentMapping::new();
        parent.add(0, "_docID");
        parent.add(1, "author");

        let mut child = DocumentMapping::new();
        child.add(0, "_docID");
        child.add(1, "name");

        parent.set_child_at(1, child);

        assert!(parent.child_at(0).is_none());
        let child_ref = parent.child_at(1).unwrap();
        assert_eq!(child_ref.first_index_of_name("name"), Some(1));
    }

    #[test]
    fn test_clone_without_render() {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping.render_keys.push(RenderKey::new(0, "_docID"));
        mapping.render_keys.push(RenderKey::new(1, "name"));

        let cloned = mapping.clone_without_render();

        assert!(cloned.render_keys.is_empty());
        assert_eq!(cloned.first_index_of_name("_docID"), Some(0));
        assert_eq!(cloned.first_index_of_name("name"), Some(1));
    }

    fn blob_read(bytes: Option<BlobBytes>, cap: u64) -> BlobRead {
        BlobRead {
            hash: false,
            size: false,
            local: false,
            bytes,
            label: "Recording.audio".to_string(),
            cap,
            handle: false,
            named: Vec::new(),
        }
    }

    #[test]
    fn a_handle_names_the_source_and_reads_no_bytes() {
        let sources = [
            inline_blob(b"hello"),
            serde_json::json!({
                "hash": "bafy-hash",
                "size": 9,
                "pieces": "bafy-root",
            }),
            serde_json::json!({
                "hash": "bafy-hash",
                "size": 9,
                "sealed": "bafy-seal",
            }),
        ];
        for source in sources {
            let mut read = blob_read(Some(BlobBytes::Whole), 1_048_576);
            read.handle = true;
            let (projected, refusal) = project_blob_partial(&source, &read, Some("bae-doc"));

            assert!(refusal.is_none(), "{refusal:?}");
            assert_eq!(projected["handle"], source);
            assert!(projected.get("bytes").is_none(), "{projected}");
        }
    }

    fn inline_blob(bytes: &[u8]) -> JsonValue {
        document::encoding::blob_to_json(&defra_core::BlobValue::inline(bytes.to_vec()))
    }

    #[test]
    fn blob_bytes_reads_the_whole_value() {
        let projected = project_blob(
            &inline_blob(b"hello"),
            &blob_read(Some(BlobBytes::Whole), 1_048_576),
        )
        .unwrap();
        assert_eq!(projected, serde_json::json!({ "bytes": "aGVsbG8=" }));
    }

    #[test]
    fn blob_bytes_reads_the_slice_it_was_given() {
        let slice = BlobSlice::new(1, Some(3));
        let projected = project_blob(
            &inline_blob(b"hello"),
            &blob_read(Some(BlobBytes::Slice(slice)), 1_048_576),
        )
        .unwrap();
        assert_eq!(projected, serde_json::json!({ "bytes": "ZWxs" }));
    }

    #[test]
    fn blob_slice_length_past_the_end_is_served_to_the_end() {
        let slice = BlobSlice::new(3, Some(64));
        let projected = project_blob(
            &inline_blob(b"hello"),
            &blob_read(Some(BlobBytes::Slice(slice)), 1_048_576),
        )
        .unwrap();
        assert_eq!(projected, serde_json::json!({ "bytes": "bG8=" }));
    }

    #[test]
    fn blob_slice_offset_past_the_end_names_the_field_offset_and_size() {
        let slice = BlobSlice::new(4_294_967_296, None);
        let error = project_blob(
            &inline_blob(b"hello"),
            &blob_read(Some(BlobBytes::Slice(slice)), 1_048_576),
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "bytes offset is past the end. Field: Recording.audio, Offset: 4294967296, Size: 5"
        );
    }

    #[test]
    fn blob_whole_bytes_over_the_cap_is_refused_with_its_size_and_cap() {
        let cap = 4;
        let mut read = blob_read(Some(BlobBytes::Whole), cap);
        read.hash = true;
        read.size = true;
        let error = project_blob(&inline_blob(b"hello"), &read).unwrap_err();
        assert_eq!(
            error.to_string(),
            "bytes response size exceeds the cap. Field: Recording.audio, Size: 5, Cap: 4; \
             read it with bytes(offset:, length:)"
        );
    }

    #[test]
    fn an_over_cap_refusal_answers_the_identity_members_beside_it() {
        let cap = 4;
        let mut read = blob_read(Some(BlobBytes::Whole), cap);
        read.hash = true;
        read.size = true;
        let (projected, refusal) = project_blob_partial(&inline_blob(b"hello"), &read, Some("d"));
        let refusal = refusal.expect("an over-cap read is refused");
        assert_eq!(
            QueryError::from(refusal).to_string(),
            "bytes response size exceeds the cap. Field: Recording.audio, Size: 5, Cap: 4; \
             read it with bytes(offset:, length:)"
        );
        assert!(projected["hash"].is_string(), "{projected:?}");
        assert_eq!(projected["size"], serde_json::json!(5));
        assert!(projected.get("bytes").is_none(), "{projected:?}");
    }

    #[test]
    fn a_refused_renamed_member_leaves_the_others_answered() {
        let named = |name: &str, member| NamedMember {
            name: name.to_string(),
            member,
        };
        let past_the_end = BlobBytes::Slice(BlobSlice::new(9, None));
        let mut read = blob_read(None, 1_048_576);
        read.named = vec![
            named("a", BlobMember::Bytes(past_the_end)),
            named("s", BlobMember::Size),
            named("t", BlobMember::TypeName),
        ];
        let (projected, refusal) = project_blob_partial(&inline_blob(b"hello"), &read, Some("d"));
        assert_eq!(
            QueryError::from(refusal.expect("the offset is refused")).to_string(),
            "bytes offset is past the end. Field: Recording.audio, Offset: 9, Size: 5"
        );
        assert_eq!(projected, serde_json::json!({ "s": 5, "t": "Blob" }));
    }

    #[test]
    fn blob_bytes_exactly_at_the_cap_is_answered_whole() {
        let projected = project_blob(
            &inline_blob(b"hello"),
            &blob_read(Some(BlobBytes::Whole), 5),
        )
        .unwrap();
        assert_eq!(projected, serde_json::json!({ "bytes": "aGVsbG8=" }));
    }

    #[test]
    fn blob_identity_is_answered_whatever_the_cap() {
        let mut read = blob_read(None, 4);
        read.hash = true;
        read.size = true;
        let projected = project_blob(&inline_blob(b"hello"), &read).unwrap();
        assert_eq!(projected["size"], serde_json::json!(5));
        assert!(projected["hash"].is_string(), "{projected:?}");
    }

    #[test]
    fn the_empty_blob_answers_its_fixed_hash_a_size_of_zero_and_no_bytes() {
        let mut read = blob_read(Some(BlobBytes::Whole), 1_048_576);
        read.hash = true;
        read.size = true;
        let projected = project_blob(&inline_blob(b""), &read).unwrap();
        assert_eq!(
            projected,
            serde_json::json!({
                "hash": defra_core::BlobValue::inline(Vec::new())
                    .id()
                    .to_cid()
                    .to_string(),
                "size": 0,
                "bytes": "",
            }),
        );
    }

    #[test]
    fn a_blob_read_of_a_null_value_answers_null() {
        let projected = project_blob(
            &JsonValue::Null,
            &blob_read(Some(BlobBytes::Whole), 1_048_576),
        )
        .unwrap();
        assert_eq!(projected, JsonValue::Null);
    }

    #[test]
    fn blob_bytes_held_in_pieces_is_a_typed_refusal() {
        let identity = defra_core::BlobValue::inline(b"hello".to_vec()).identity_only();
        let error = project_blob(
            &document::encoding::blob_to_json(&identity),
            &blob_read(Some(BlobBytes::Whole), 1_048_576),
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "bytes are held in pieces and cannot be read here. Field: Recording.audio"
        );
    }

    #[test]
    fn an_inline_blob_is_local() {
        let mut read = blob_read(None, 1_048_576);
        read.local = true;
        let projected = project_blob(&inline_blob(b"hello"), &read).unwrap();
        assert_eq!(projected, serde_json::json!({ "local": true }));

        let empty = project_blob(&inline_blob(b""), &read).unwrap();
        assert_eq!(empty, serde_json::json!({ "local": true }));
    }

    #[test]
    fn a_users_placeholder_shaped_object_is_not_taken_for_one() {
        let mut read = blob_read(None, 1_048_576);
        read.local = true;
        let value = serde_json::json!({
            "hash": "bafy",
            "size": 5,
            "bytes": {"doc": "d", "source": "root", "sealed": false, "field": "C.f"},
        });
        let projected = project_blob(&value, &read).unwrap();
        assert_eq!(projected, serde_json::json!({ "local": null }));
    }

    #[test]
    fn a_value_without_its_size_answers_only_what_a_view_kept() {
        let mut read = blob_read(None, 1_048_576);
        read.local = true;
        for (kept, local) in [
            (
                serde_json::json!({ "local": false }),
                JsonValue::Bool(false),
            ),
            (serde_json::json!({ "local": true }), JsonValue::Bool(true)),
            (serde_json::json!({ "hash": "bafy" }), JsonValue::Null),
            (
                serde_json::json!({ "hash": "bafy", "size": 5 }),
                JsonValue::Null,
            ),
        ] {
            let projected = project_blob(&kept, &read).unwrap();
            assert_eq!(projected["local"], local, "{kept}");
        }

        let error = project_blob(
            &serde_json::json!({ "hash": "bafy" }),
            &blob_read(Some(BlobBytes::Whole), 1_048_576),
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "bytes are held in pieces and cannot be read here. Field: Recording.audio"
        );
    }

    #[test]
    fn a_partial_value_reads_its_held_bytes_whole_with_a_null_size() {
        let mut read = blob_read(Some(BlobBytes::Whole), 1_048_576);
        read.size = true;
        let projected = project_blob(&serde_json::json!({ "bytes": "ZWw=" }), &read).unwrap();
        assert_eq!(
            projected,
            serde_json::json!({ "size": null, "bytes": "ZWw=" })
        );
    }

    #[test]
    fn a_partial_value_slices_its_held_bytes() {
        let slice = BlobSlice::new(1, None);
        let projected = project_blob(
            &serde_json::json!({ "bytes": "ZWw=" }),
            &blob_read(Some(BlobBytes::Slice(slice)), 1_048_576),
        )
        .unwrap();
        assert_eq!(projected, serde_json::json!({ "bytes": "bA==" }));
    }

    #[test]
    fn a_partial_value_slice_offset_past_its_end_names_its_held_length() {
        let slice = BlobSlice::new(2, None);
        let error = project_blob(
            &serde_json::json!({ "bytes": "ZWw=" }),
            &blob_read(Some(BlobBytes::Slice(slice)), 1_048_576),
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "bytes offset is past the end. Field: Recording.audio, Offset: 2, Size: 2"
        );
    }

    #[test]
    fn bytes_the_source_of_a_view_refused_are_left_out() {
        let mut read = blob_read(Some(BlobBytes::Whole), 1_048_576);
        read.size = true;
        let refused = serde_json::json!({ "size": 5, "bytes": null });
        let projected = project_blob(&refused, &read).unwrap();
        assert_eq!(projected, serde_json::json!({ "size": 5 }));
    }

    #[test]
    fn a_partial_value_keeps_the_size_it_was_given() {
        let mut read = blob_read(Some(BlobBytes::Whole), 1_048_576);
        read.size = true;
        let projected =
            project_blob(&serde_json::json!({ "size": 5, "bytes": "ZWw=" }), &read).unwrap();
        assert_eq!(projected, serde_json::json!({ "size": 5, "bytes": "ZWw=" }));
    }
}
