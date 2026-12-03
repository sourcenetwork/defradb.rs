use document::NormalValue;
use serde::{Deserialize, Serialize};

use crate::error::Error;

/// One embedding a committed write owes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PendingEmbedding {
    pub collection: String,
    pub doc_id: String,
    pub field: String,
    /// The vector the write left in place. A later explicit vector is not
    /// overwritten by a provider answer for the earlier source text.
    #[serde(with = "expected_vector")]
    pub expected_vector: Option<NormalValue>,
    pub provider: String,
    pub url: String,
    pub model: String,
    pub creator: Option<String>,
    pub encrypt_doc: bool,
    pub encrypt_fields: Vec<String>,
    /// How many times the provider or the write failed this record.
    #[serde(default)]
    pub failures: u32,
    /// When, on the drain's clock in microseconds, the record may be asked
    /// again. Zero for a record no attempt failed yet.
    #[serde(default)]
    pub not_before_micros: u64,
}

#[derive(Serialize)]
enum ExpectedVectorRef<'a> {
    Absent,
    Value(&'a NormalValue),
}

#[derive(Deserialize)]
enum ExpectedVector {
    Absent,
    Value(NormalValue),
}

mod expected_vector {
    use super::{ExpectedVector, ExpectedVectorRef, NormalValue};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S>(value: &Option<NormalValue>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(value) => ExpectedVectorRef::Value(value).serialize(serializer),
            None => ExpectedVectorRef::Absent.serialize(serializer),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<NormalValue>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(match ExpectedVector::deserialize(deserializer)? {
            ExpectedVector::Absent => None,
            ExpectedVector::Value(value) => Some(value),
        })
    }
}

impl PendingEmbedding {
    pub(crate) fn encode(&self) -> crate::Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|error| Error::Other(error.to_string()))
    }

    pub(crate) fn decode(bytes: &[u8]) -> crate::Result<Self> {
        serde_json::from_slice(bytes).map_err(|error| Error::Other(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::PendingEmbedding;
    use document::NormalValue;

    #[test]
    fn every_field_reads_back_after_encoding() {
        let record = PendingEmbedding {
            collection: "Users".into(),
            doc_id: "bae-one".into(),
            field: "name_v".into(),
            expected_vector: Some(NormalValue::Null),
            provider: "openai".into(),
            url: "http://localhost:11434/api".into(),
            model: "model".into(),
            creator: Some("did:key:one".into()),
            encrypt_doc: true,
            encrypt_fields: vec!["name".into()],
            failures: 3,
            not_before_micros: 7_000_000,
        };

        let decoded = PendingEmbedding::decode(&record.encode().unwrap()).unwrap();

        assert_eq!(decoded.collection, record.collection);
        assert_eq!(decoded.doc_id, record.doc_id);
        assert_eq!(decoded.field, record.field);
        assert_eq!(decoded.expected_vector, record.expected_vector);
        assert_eq!(decoded.provider, record.provider);
        assert_eq!(decoded.url, record.url);
        assert_eq!(decoded.model, record.model);
        assert_eq!(decoded.creator, record.creator);
        assert_eq!(decoded.encrypt_doc, record.encrypt_doc);
        assert_eq!(decoded.encrypt_fields, record.encrypt_fields);
        assert_eq!(decoded.failures, record.failures);
        assert_eq!(decoded.not_before_micros, record.not_before_micros);
    }
}
