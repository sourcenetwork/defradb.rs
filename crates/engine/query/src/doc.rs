//! Document data types yielded by query plan nodes.

use serde_json::Value as JsonValue;

use crate::plan::row_key::RowKey;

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
    /// What orders a view's row among the rows a view above it reads.
    row_key: Option<Box<RowKey>>,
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
            row_key: None,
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
            row_key: None,
        }
    }

    /// Get the document ID (field at index 0)
    pub fn doc_id(&self) -> Option<&str> {
        self.fields
            .first()
            .and_then(|f| f.as_ref())
            .and_then(|v| v.as_str())
    }

    /// Set the document ID (field at index 0)
    pub fn set_doc_id(&mut self, doc_id: impl Into<String>) {
        if self.fields.is_empty() {
            self.fields.push(None);
        }
        self.fields[0] = Some(JsonValue::String(doc_id.into()));
    }

    /// The row key of a view's row, when a view above it sorts by it.
    pub(crate) fn row_key(&self) -> Option<&RowKey> {
        self.row_key.as_deref()
    }

    pub(crate) fn set_row_key(&mut self, key: RowKey) {
        self.row_key = Some(Box::new(key));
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

    /// Clone the document with the field at `index` left unset.
    ///
    /// For a field that is large (a vector) and no longer needed downstream.
    pub fn clone_without_field(&self, index: usize) -> Self {
        let fields = self
            .fields
            .iter()
            .enumerate()
            .map(|(i, field)| if i == index { None } else { field.clone() })
            .collect();
        Self {
            hidden: self.hidden,
            fields,
            status: self.status,
            collection_version_id: self.collection_version_id.clone(),
            stored_field_count: self.stored_field_count,
            unrenderable_json: self.unrenderable_json,
            row_key: self.row_key.clone(),
        }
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
