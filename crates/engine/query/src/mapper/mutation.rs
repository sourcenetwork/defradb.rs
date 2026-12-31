//! Mutation types for GraphQL mutation operations
//!
//! Defines types for CREATE, UPDATE, and DELETE mutations following
//! Go DefraDB's mutation patterns.

use rapidhash::{HashMapExt, RapidHashMap};
use serde_json::Value as JsonValue;

use super::{split_update_input, Filter, InputOp, Requestable};
use crate::document::DocumentMapping;

/// An update's implicitly set fields, then its explicit ops by field.
pub type UpdateSplit = (
    RapidHashMap<String, JsonValue>,
    RapidHashMap<String, InputOp>,
);

/// Type of mutation operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationType {
    /// Add new documents
    Add,
    /// Update existing documents
    Update,
    /// Delete existing documents
    Delete,
    /// Create or update documents (insert if not exists, update if exists)
    Upsert,
    /// Permanently remove all or matching documents from local storage.
    Truncate,
}

impl MutationType {
    /// Parse mutation type from operation prefix.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// MutationType::from_prefix("add") // Some(Add)
    /// MutationType::from_prefix("update") // Some(Update)
    /// MutationType::from_prefix("delete") // Some(Delete)
    /// ```
    pub fn from_prefix(prefix: &str) -> Option<Self> {
        match prefix.to_lowercase().as_str() {
            "add" | "create" => Some(Self::Add),
            "update" => Some(Self::Update),
            "delete" => Some(Self::Delete),
            "upsert" => Some(Self::Upsert),
            "truncate" => Some(Self::Truncate),
            _ => None,
        }
    }

    /// Get the operation prefix string.
    pub fn as_prefix(&self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Update => "update",
            Self::Delete => "delete",
            Self::Upsert => "upsert",
            Self::Truncate => "truncate",
        }
    }
}

/// A GraphQL mutation operation.
///
/// Represents a single mutation like `add_Users(input: [...]) { ... }`.
#[derive(Debug, Clone)]
pub struct Mutation {
    /// Type of mutation (create, update, delete)
    pub mutation_type: MutationType,
    /// Target collection name
    pub collection_name: String,
    /// GraphQL alias for this mutation (e.g., "john" in `john: update_Users(...)`)
    pub alias: Option<String>,
    /// For CREATE: Array of documents to create (each is a field-value map)
    pub create_input: Vec<RapidHashMap<String, JsonValue>>,
    /// For UPDATE: Fields to update (patch), and explicit CRDT ops keyed by
    /// op name; [`Mutation::split_update`] tells them apart.
    pub update_input: RapidHashMap<String, JsonValue>,
    /// For UPDATE/DELETE: Specific document IDs to target
    pub doc_ids: Option<Vec<String>>,
    /// For UPDATE/DELETE: Filter to find documents to target
    pub filter: Option<Filter>,
    /// Fields to return after mutation
    pub fields: Vec<Requestable>,
    /// Document mapping for result fields
    pub document_mapping: DocumentMapping,
    /// Whether to encrypt the entire document
    pub encrypt_doc: bool,
    /// Specific field names to encrypt (field-level encryption)
    pub encrypt_fields: Vec<String>,
}

impl Mutation {
    /// The encryption this mutation asks its writes for, if it asks for any.
    pub fn encryption(&self) -> Option<defra_core::encryption::EncryptionConfig> {
        (self.encrypt_doc || !self.encrypt_fields.is_empty()).then(|| {
            defra_core::encryption::EncryptionConfig {
                encrypt_doc: self.encrypt_doc,
                encrypt_fields: self.encrypt_fields.clone(),
            }
        })
    }

    /// Create a new CREATE mutation.
    pub fn create(collection_name: impl Into<String>) -> Self {
        Self {
            mutation_type: MutationType::Add,
            collection_name: collection_name.into(),
            alias: None,
            create_input: Vec::new(),
            update_input: RapidHashMap::new(),
            doc_ids: None,
            filter: None,
            fields: Vec::new(),
            document_mapping: DocumentMapping::new(),
            encrypt_doc: false,
            encrypt_fields: Vec::new(),
        }
    }

    /// Create a new UPDATE mutation.
    pub fn update(collection_name: impl Into<String>) -> Self {
        Self {
            mutation_type: MutationType::Update,
            collection_name: collection_name.into(),
            alias: None,
            create_input: Vec::new(),
            update_input: RapidHashMap::new(),
            doc_ids: None,
            filter: None,
            fields: Vec::new(),
            document_mapping: DocumentMapping::new(),
            encrypt_doc: false,
            encrypt_fields: Vec::new(),
        }
    }

    /// Create a new DELETE mutation.
    pub fn delete(collection_name: impl Into<String>) -> Self {
        Self {
            mutation_type: MutationType::Delete,
            collection_name: collection_name.into(),
            alias: None,
            create_input: Vec::new(),
            update_input: RapidHashMap::new(),
            doc_ids: None,
            filter: None,
            fields: Vec::new(),
            document_mapping: DocumentMapping::new(),
            encrypt_doc: false,
            encrypt_fields: Vec::new(),
        }
    }

    /// Create a new UPSERT mutation.
    pub fn upsert(collection_name: impl Into<String>) -> Self {
        Self {
            mutation_type: MutationType::Upsert,
            collection_name: collection_name.into(),
            alias: None,
            create_input: Vec::new(),
            update_input: RapidHashMap::new(),
            doc_ids: None,
            filter: None,
            fields: Vec::new(),
            document_mapping: DocumentMapping::new(),
            encrypt_doc: false,
            encrypt_fields: Vec::new(),
        }
    }

    /// Create a new TRUNCATE mutation.
    pub fn truncate(collection_name: impl Into<String>) -> Self {
        Self {
            mutation_type: MutationType::Truncate,
            collection_name: collection_name.into(),
            alias: None,
            create_input: Vec::new(),
            update_input: RapidHashMap::new(),
            doc_ids: None,
            filter: None,
            fields: Vec::new(),
            document_mapping: DocumentMapping::new(),
            encrypt_doc: false,
            encrypt_fields: Vec::new(),
        }
    }

    /// The documents a truncate removes, as Go's mapper folds its arguments:
    /// `docID` and `filter` together are `{_and: [{_docID: {_in: ids}}, filter]}`,
    /// either alone is itself, and neither is every document (`None`).
    pub fn truncate_filter(&self) -> Option<Filter> {
        let Some(doc_ids) = &self.doc_ids else {
            return self.filter.clone();
        };
        let mut conditions = serde_json::Map::new();
        conditions.insert("_docID".to_owned(), serde_json::json!({ "_in": doc_ids }));
        let by_doc_id = Filter::from_conditions(conditions);
        Some(match &self.filter {
            Some(filter) => by_doc_id.and(filter.clone()),
            None => by_doc_id,
        })
    }

    /// Set the GraphQL alias for this mutation.
    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }

    /// Get the response key: alias if set, otherwise "{operation}_{collection}".
    pub fn output_name(&self) -> String {
        if let Some(ref alias) = self.alias {
            alias.clone()
        } else {
            format!(
                "{}_{}",
                self.mutation_type.as_prefix(),
                self.collection_name
            )
        }
    }

    /// Set create input (array of documents to create).
    pub fn with_create_input(mut self, input: Vec<RapidHashMap<String, JsonValue>>) -> Self {
        self.create_input = input;
        self
    }

    /// Set update input (fields to update).
    pub fn with_update_input(mut self, input: RapidHashMap<String, JsonValue>) -> Self {
        self.update_input = input;
        self
    }

    /// This update's implicitly set fields and its explicit ops. A key that
    /// names a field of `collection` is that field, never an op.
    pub fn split_update(
        &self,
        collection: &schema::CollectionVersion,
    ) -> crate::error::Result<UpdateSplit> {
        split_update_input(&self.update_input, |key| {
            collection.field_by_name(key).is_some()
        })
    }

    /// Every field this update writes, through its input or an op.
    pub fn update_fields(
        &self,
        collection: &schema::CollectionVersion,
    ) -> crate::error::Result<rapidhash::RapidHashSet<String>> {
        let (fields, ops) = self.split_update(collection)?;
        Ok(fields.into_keys().chain(ops.into_keys()).collect())
    }

    /// Set document IDs to target.
    pub fn with_doc_ids(mut self, doc_ids: Vec<String>) -> Self {
        self.doc_ids = Some(doc_ids);
        self
    }

    /// Set filter to find documents.
    pub fn with_filter(mut self, filter: Filter) -> Self {
        self.filter = Some(filter);
        self
    }

    /// Set fields to return.
    pub fn with_fields(mut self, fields: Vec<Requestable>) -> Self {
        self.fields = fields;
        self
    }

    /// Set document mapping.
    pub fn with_document_mapping(mut self, mapping: DocumentMapping) -> Self {
        self.document_mapping = mapping;
        self
    }

    /// What the result this mutation asks for cannot have, when it asks for a
    /// date calculation: the aggregates of the result and of the documents it
    /// selects are not calculated, and a
    /// deleted document has nothing left to measure.
    pub fn date_maths_refusal(&self) -> Option<&'static str> {
        if super::types::any_date_aggregates(&self.fields) {
            return Some(
                "the aggregates of a duration, EARLIEST and LATEST are not available in the result of a mutation",
            );
        }
        let measures = self.fields.iter().any(|field| match field {
            Requestable::Duration(_) => true,
            Requestable::Select(select) => select.has_date_maths_deep(),
            _ => false,
        });
        (measures && self.mutation_type == MutationType::Delete)
            .then_some("a date calculation is not available in the result of a delete")
    }

    /// Get all requested simple fields (not nested selects or aggregates).
    pub fn requested_fields(&self) -> Vec<&super::Field> {
        self.fields
            .iter()
            .filter_map(|r| match r {
                Requestable::Field(f) => Some(f),
                _ => None,
            })
            .collect()
    }
}

/// Parse a mutation field name into (operation_type, collection_name).
///
/// # Examples
///
/// ```ignore
/// parse_mutation_name("add_Users") // Ok((Create, "Users"))
/// parse_mutation_name("update_my_collection") // Ok((Update, "my_collection"))
/// parse_mutation_name("delete_Posts") // Ok((Delete, "Posts"))
/// parse_mutation_name("Users") // Err("...")
/// ```
pub fn parse_mutation_name(name: &str) -> crate::Result<(MutationType, String)> {
    parse_mutation_name_raw(name).map_err(crate::error::QueryError::MutationName)
}

pub(crate) fn parse_mutation_name_raw(name: &str) -> Result<(MutationType, String), String> {
    // Find the first underscore
    let underscore_pos = name.find('_').ok_or_else(|| {
        format!(
            "Invalid mutation name '{}': expected format 'operation_collection' (e.g., 'add_Users')",
            name
        )
    })?;

    let prefix = &name[..underscore_pos];
    let collection = &name[underscore_pos + 1..];

    if collection.is_empty() {
        return Err(format!(
            "Invalid mutation name '{}': collection name cannot be empty",
            name
        ));
    }

    let mutation_type = MutationType::from_prefix(prefix)
        .ok_or_else(|| format!("Cannot query field \"{}\" on type \"Mutation\".", name))?;

    Ok((mutation_type, collection.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mutation_type_from_prefix() {
        assert_eq!(MutationType::from_prefix("create"), Some(MutationType::Add));
        assert_eq!(MutationType::from_prefix("CREATE"), Some(MutationType::Add));
        assert_eq!(
            MutationType::from_prefix("update"),
            Some(MutationType::Update)
        );
        assert_eq!(
            MutationType::from_prefix("delete"),
            Some(MutationType::Delete)
        );
        assert_eq!(
            MutationType::from_prefix("upsert"),
            Some(MutationType::Upsert)
        );
        assert_eq!(
            MutationType::from_prefix("UPSERT"),
            Some(MutationType::Upsert)
        );
        assert_eq!(MutationType::from_prefix("invalid"), None);
    }

    #[test]
    fn test_parse_mutation_name() {
        let (typ, name) = parse_mutation_name("add_Users").unwrap();
        assert_eq!(typ, MutationType::Add);
        assert_eq!(name, "Users");

        // "create_" still accepted as backward-compatible alias
        let (typ, name) = parse_mutation_name("create_Users").unwrap();
        assert_eq!(typ, MutationType::Add);
        assert_eq!(name, "Users");

        let (typ, name) = parse_mutation_name("update_my_collection").unwrap();
        assert_eq!(typ, MutationType::Update);
        assert_eq!(name, "my_collection");

        let (typ, name) = parse_mutation_name("delete_Posts").unwrap();
        assert_eq!(typ, MutationType::Delete);
        assert_eq!(name, "Posts");
    }

    #[test]
    fn test_parse_mutation_name_errors() {
        assert!(parse_mutation_name("Users").is_err());
        assert!(parse_mutation_name("create_").is_err());
        assert!(parse_mutation_name("invalid_Users").is_err());
    }

    #[test]
    fn test_mutation_builders() {
        let create = Mutation::create("Users").with_create_input(vec![{
            let mut m = RapidHashMap::new();
            m.insert("name".to_string(), JsonValue::String("Alice".to_string()));
            m
        }]);

        assert_eq!(create.mutation_type, MutationType::Add);
        assert_eq!(create.collection_name, "Users");
        assert_eq!(create.create_input.len(), 1);

        let update = Mutation::update("Users")
            .with_doc_ids(vec!["bae-123".to_string()])
            .with_update_input({
                let mut m = RapidHashMap::new();
                m.insert(
                    "email".to_string(),
                    JsonValue::String("new@example.com".to_string()),
                );
                m
            });

        assert_eq!(update.mutation_type, MutationType::Update);
        assert!(update.doc_ids.is_some());

        let delete = Mutation::delete("Users").with_doc_ids(vec!["bae-456".to_string()]);

        assert_eq!(delete.mutation_type, MutationType::Delete);
    }
}
