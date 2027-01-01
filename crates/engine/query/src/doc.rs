//! Document data types yielded by query plan nodes.

use serde_json::Value as JsonValue;

use crate::error::BlobRefusal;

/// Document status (active or deleted)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DocStatus {
    #[default]
    Active,
    Deleted,
}

/// Document fields as a vector of optional JSON values
pub type DocFields = Vec<Option<JsonValue>>;

/// A document yielded by plan nodes
#[derive(Debug, Clone, Default)]
pub struct Doc {
    /// Whether this doc should be hidden from final output
    pub hidden: bool,
    /// Field values indexed by position
    fields: DocFields,
    /// Document status
    pub status: DocStatus,
    /// Collection version ID (for migrations)
    pub collection_version_id: Option<String>,
    /// Number of stored fields from the original document (for fieldFetches metrics)
    pub stored_field_count: usize,
    /// A selected JSON field cannot be rendered. Only the output path may
    /// defer its error until after the row passes filtering and permissions.
    pub(crate) unrenderable_json: bool,
    /// Refusals to report in the query's errors, carried so a join can forward them.
    refusals: Vec<BlobRefusal>,
    /// The document a view row's Blobs belong to, when the row names none.
    blob_source: Option<String>,
}

impl Doc {
    /// Create a new document with the given number of fields
    pub fn new(num_fields: usize) -> Self {
        Self {
            hidden: false,
            fields: vec![None; num_fields],
            status: DocStatus::Active,
            collection_version_id: None,
            stored_field_count: 0,
            unrenderable_json: false,
            refusals: Vec::new(),
            blob_source: None,
        }
    }

    /// Create a new document from existing fields
    pub fn with_fields(fields: DocFields) -> Self {
        Self {
            hidden: false,
            fields,
            status: DocStatus::Active,
            collection_version_id: None,
            stored_field_count: 0,
            unrenderable_json: false,
            refusals: Vec::new(),
            blob_source: None,
        }
    }

    /// Get the document ID (field at index 0)
    pub fn doc_id(&self) -> Option<&str> {
        self.fields
            .first()
            .and_then(|f| f.as_ref())
            .and_then(|v| v.as_str())
    }

    /// The document whose pieces this row's Blobs are read as.
    pub(crate) fn blob_doc_id(&self) -> Option<&str> {
        self.doc_id().or(self.blob_source.as_deref())
    }

    pub(crate) fn set_blob_source(&mut self, doc_id: Option<&str>) {
        self.blob_source = doc_id.map(str::to_owned);
    }

    /// Set the document ID (field at index 0)
    pub fn set_doc_id(&mut self, doc_id: impl Into<String>) {
        if self.fields.is_empty() {
            self.fields.push(None);
        }
        self.fields[0] = Some(JsonValue::String(doc_id.into()));
    }

    /// Get a field value by index
    pub fn get(&self, index: usize) -> Option<&JsonValue> {
        self.fields.get(index).and_then(|f| f.as_ref())
    }

    /// Set a field value by index
    pub fn set(&mut self, index: usize, value: JsonValue) {
        if index >= self.fields.len() {
            self.fields.resize(index + 1, None);
        }
        self.fields[index] = Some(value);
    }

    /// Get all fields as a slice
    pub fn fields(&self) -> &[Option<JsonValue>] {
        &self.fields
    }

    /// Get the number of fields
    pub fn num_fields(&self) -> usize {
        self.fields.len()
    }

    /// Move a field value out of the document, leaving `None` at its index.
    pub fn take_field(&mut self, index: usize) -> Option<JsonValue> {
        self.fields.get_mut(index).and_then(Option::take)
    }

    /// Clone the document
    pub fn deep_clone(&self) -> Self {
        self.clone()
    }

    /// Keep the refusals met while rendering this document.
    pub fn refuse(&mut self, errors: impl IntoIterator<Item = BlobRefusal>) {
        self.refusals.extend(errors);
    }

    pub(crate) fn take_refusals(&mut self) -> Vec<BlobRefusal> {
        std::mem::take(&mut self.refusals)
    }

    /// The refusals met while rendering this document.
    pub fn refusals(&self) -> &[BlobRefusal] {
        &self.refusals
    }

    /// Mark as deleted
    pub fn mark_deleted(&mut self) {
        self.status = DocStatus::Deleted;
    }

    /// Check if deleted
    pub fn is_deleted(&self) -> bool {
        self.status == DocStatus::Deleted
    }
}
