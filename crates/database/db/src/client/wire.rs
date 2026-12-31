//! The JSON shapes of the client API's index bodies and answers and its small
//! answers, as Go's HTTP API writes them: HTTP and the P2P dispatcher read and
//! write the same ones, so a body means the same on every surface.

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

mod access;
mod index;
mod node;

pub use access::{
    ActorRelationshipAddedAnswer, ActorRelationshipDeletedAnswer, CollectionRelationshipBody,
    DocDecisionAnswer, DocDecisionBody, DocRelationshipAddedAnswer, DocRelationshipBody,
    DocRelationshipDeletedAnswer, NodeAcpStatusAnswer, NodeRelationshipBody, OwnDocumentAnswer,
    OwnDocumentsAnswer, OwnDocumentsBody, PolicyAnswer, PolicyIdAnswer, SourcePermissionAnswer,
    StagedAnswer,
};
pub use index::{CreateIndexBody, IndexAnswer, IndexedFieldBody, ListedIndexAnswer};
pub use node::{hex_bytes, BatchVerifyBody, NodeIdentityAnswer, SignedBlockAnswer};

const IDENTIFIER_RULE: &str = "must match [A-Za-z_][A-Za-z0-9_]*";

/// A body the client API refuses before the core sees it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("invalid collection name '{0}': {IDENTIFIER_RULE}")]
    CollectionName(String),
    #[error("invalid field name '{0}': {IDENTIFIER_RULE}")]
    FieldName(String),
    #[error("invalid index name '{0}': {IDENTIFIER_RULE}")]
    IndexName(String),
    #[error("at least one field is required")]
    NoFields,
    #[error("{0}")]
    DocId(String),
    #[error("filter is required")]
    FilterRequired,
    #[error("field_name is required")]
    FieldNameRequired,
    #[error("'name' query parameter must contain at least one non-empty name")]
    NoCollectionNames,
    #[error("invalid lens config JSON: {0}")]
    LensConfig(String),
    /// The core listed lenses it cannot read back: its own fault.
    #[error("{0}")]
    LensListing(String),
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Refuses a collection name that is not an identifier.
pub fn validate_collection_name(name: &str) -> Result<()> {
    match is_identifier(name) {
        true => Ok(()),
        false => Err(WireError::CollectionName(name.to_owned()).into()),
    }
}

/// Public index names are identifiers; a full-text index's canonical internal
/// name is accepted so the same listed name can remove it.
pub fn validate_index_name(name: &str) -> Result<()> {
    let canonical = name
        .strip_prefix("__fulltext__:")
        .is_some_and(is_identifier);
    match is_identifier(name) || canonical {
        true => Ok(()),
        false => Err(WireError::IndexName(name.to_owned()).into()),
    }
}

/// The text of a patch to the collections: Go takes it as a string or as the
/// array of operations itself.
pub fn patch_text(patch: serde_json::Value) -> String {
    match patch {
        serde_json::Value::String(text) => text,
        operations => operations.to_string(),
    }
}

/// The filter of a truncate that names one. Go refuses a body that carries
/// none, so a missing or null one is refused here.
pub fn truncate_filter(filter: serde_json::Value) -> Result<query::documents::Filter> {
    match filter {
        serde_json::Value::Null => Err(WireError::FilterRequired.into()),
        filter => Ok(query::documents::Filter::from(filter)),
    }
}

/// The collections a request names, each trimmed, an empty one dropped.
pub fn collection_names<I, S>(names: I) -> Result<Vec<String>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let names: Vec<String> = names
        .into_iter()
        .map(|name| name.as_ref().trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect();
    match names.is_empty() {
        true => Err(WireError::NoCollectionNames.into()),
        false => Ok(names),
    }
}

/// What a collection that already exists does when a schema defines it again.
pub fn if_exists(if_missing: bool) -> schema::IfExists {
    match if_missing {
        true => schema::IfExists::KeepSame,
        false => schema::IfExists::Refuse,
    }
}

/// A lens configuration from the wire.
pub fn lens_config(text: &str) -> Result<lens::LensConfig> {
    serde_json::from_str(text).map_err(|error| WireError::LensConfig(error.to_string()).into())
}

/// Every stored lens, by content ID: `{"lenses": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LensesAnswer {
    pub lenses: serde_json::Value,
}

impl LensesAnswer {
    /// The lenses `listed` holds, as the core writes them.
    pub fn of_listing(listed: &str) -> Result<Self> {
        serde_json::from_str(listed)
            .map(|lenses| Self { lenses })
            .map_err(|error| WireError::LensListing(error.to_string()).into())
    }
}

/// An encrypted index as Go lists it: every one is an equality index.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedIndexAnswer {
    /// The collection, for grouping a listing of every collection's indexes;
    /// it is not on the wire.
    #[serde(skip)]
    pub collection: String,
    #[serde(rename = "FieldName")]
    pub field_name: String,
    #[serde(rename = "Type")]
    pub index_type: String,
}

impl EncryptedIndexAnswer {
    pub fn equality(collection: &str, field_name: String) -> Self {
        Self {
            collection: collection.to_owned(),
            field_name,
            index_type: "equality".to_owned(),
        }
    }
}

impl EncryptedIndexAnswer {
    /// Go's unscoped listing: the indexes by collection name.
    pub fn grouped(
        indexes: Vec<(String, Vec<String>)>,
    ) -> std::collections::BTreeMap<String, Vec<Self>> {
        let mut by_collection = std::collections::BTreeMap::<String, Vec<Self>>::new();
        for (collection, fields) in indexes {
            let answers: Vec<Self> = fields
                .into_iter()
                .map(|field| Self::equality(&collection, field))
                .collect();
            by_collection.entry(collection).or_default().extend(answers);
        }
        by_collection
    }
}

/// `{"exists": bool}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExistsAnswer {
    pub exists: bool,
}

/// `{"count": n}`: how many documents a purge, or commits a history prune,
/// removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountAnswer {
    pub count: usize,
}

/// The ID of a stored lens: `{"lensId": id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LensIdAnswer {
    #[serde(rename = "lensId")]
    pub lens_id: String,
}

/// Go's body to hard-delete documents by ID.
#[derive(Debug, Clone, Deserialize)]
pub struct PurgeDocumentsBody {
    #[serde(rename = "docIDs")]
    pub doc_ids: Vec<String>,
}

impl PurgeDocumentsBody {
    /// The document IDs, refusing the first that is not one.
    pub fn parse(&self) -> Result<Vec<document::DocID>> {
        self.doc_ids
            .iter()
            .map(|id| document::DocID::from_string(id))
            .collect::<std::result::Result<_, _>>()
            .map_err(|error| Error::Wire(WireError::DocId(error.to_string())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_start_with_a_letter_or_underscore() {
        for valid in ["Users", "_x", "a1_b"] {
            assert!(validate_collection_name(valid).is_ok(), "{valid}");
        }
        for invalid in ["", "1a", "a-b", "a b", "a/b"] {
            assert!(validate_collection_name(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn only_the_canonical_fulltext_name_extends_index_name_validation() {
        assert!(validate_index_name("by_body").is_ok());
        assert!(validate_index_name("__fulltext__:body").is_ok());
        assert!(validate_index_name("__fulltext__:body/path").is_err());
        assert!(validate_index_name("other:body").is_err());
    }

    #[test]
    fn the_small_answers_keep_their_keys() {
        assert_eq!(
            serde_json::to_string(&ExistsAnswer { exists: true }).unwrap(),
            r#"{"exists":true}"#
        );
        assert_eq!(
            serde_json::to_string(&CountAnswer { count: 3 }).unwrap(),
            r#"{"count":3}"#
        );
        assert_eq!(
            serde_json::to_string(&LensIdAnswer {
                lens_id: "x".to_owned()
            })
            .unwrap(),
            r#"{"lensId":"x"}"#
        );
    }

    #[test]
    fn a_purge_body_refuses_a_malformed_document_id() {
        let body: PurgeDocumentsBody = serde_json::from_str(r#"{"docIDs":["nope"]}"#).unwrap();
        assert!(body.parse().is_err());
    }
}
