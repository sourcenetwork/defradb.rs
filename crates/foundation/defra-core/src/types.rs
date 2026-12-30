//! Core type definitions for DefraDB

use crate::doc_id::ParsedDocId;
use crate::{Error, Result};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use std::fmt::{self, Write};

/// Document identifier.
///
/// Canonical format: `{base32(version)}-{uuid}`
/// Example: `bae-c94acbfa-dd53-40d0-97f3-29ce16c333fc`
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DocId(String);

impl DocId {
    /// Store every accepted spelling of the same document ID in canonical form.
    pub fn new<I>(id: I) -> Result<Self>
    where
        I: Into<String>,
    {
        let mut id = id.into();
        let parsed = ParsedDocId::from_string(&id)
            .map_err(|err| Error::InvalidDocumentId(err.to_string()))?;
        id.clear();
        write!(id, "{parsed}").expect("writing to a String cannot fail");
        Ok(Self(id))
    }

    /// Create a DocId without validating the string format.
    pub fn new_unchecked(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Get the string representation
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DocId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::str::FromStr for DocId {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::new(s)
    }
}

impl Serialize for DocId {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for DocId {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(de::Error::custom)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_docid_creation() {
        let id = DocId::new_unchecked("bae-test123");
        assert_eq!(id.as_str(), "bae-test123");
    }

    #[test]
    #[mantra_macros::req_test("defra.document.id.checked")]
    fn checked_spellings_share_one_document_id() {
        use rapidhash::{HashSetExt, RapidHashSet};

        let canonical = "bae-c94acbfa-dd53-40d0-97f3-29ce16c333fc";
        let encoded = serde_json::to_string(canonical).unwrap();
        let mut ids = RapidHashSet::new();
        for text in [
            canonical,
            "bae-c94acbfadd5340d097f329ce16c333fc",
            "bae-{C94ACBFA-DD53-40D0-97F3-29CE16C333FC}",
            "bae-urn:uuid:c94acbfadd5340d097f329ce16c333fc",
            "f01-c94acbfa-dd53-40d0-97f3-29ce16c333fc",
        ] {
            let json = serde_json::to_string(text).unwrap();
            for id in [
                DocId::new(text).unwrap(),
                text.parse::<DocId>().unwrap(),
                serde_json::from_str::<DocId>(&json).unwrap(),
            ] {
                assert_eq!(id.as_str(), canonical);
                assert_eq!(id.to_string(), canonical);
                assert_eq!(serde_json::to_string(&id).unwrap(), encoded);
                ids.insert(id);
            }
            assert_eq!(DocId::new_unchecked(text).as_str(), text);
        }
        assert_eq!(ids.len(), 1);
        assert!(ids.insert(DocId::new("bae-c94acbfa-dd53-40d0-97f3-29ce16c333fd").unwrap()));
        assert!("bae-invalid".parse::<DocId>().is_err());
    }

    #[test]
    fn test_docid_validation() {
        assert!(DocId::new("bae-c94acbfa-dd53-40d0-97f3-29ce16c333fc").is_ok());
        assert!(DocId::new("doc1").is_err());
    }

    #[test]
    fn test_docid_deserialization_rejects_invalid_values() {
        let err = serde_json::from_str::<DocId>("\"doc1\"").unwrap_err();
        assert!(err.to_string().contains("invalid document ID"));
    }
}
