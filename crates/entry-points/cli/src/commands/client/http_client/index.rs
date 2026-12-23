//! Index HTTP client methods

use std::collections::BTreeMap;

use net::http::Method;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use urlencoding::encode;

use super::HttpClient;
use crate::error::Result;

/// Go's index create body (`client.IndexDescriptionCreateRequest`).
#[derive(Debug, Serialize)]
struct GoIndexCreateRequest<'fields> {
    #[serde(rename = "Name", skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(rename = "Fields")]
    fields: &'fields [schema::IndexedFieldDescription],
    #[serde(rename = "Unique", skip_serializing_if = "std::ops::Not::not")]
    unique: bool,
    #[serde(rename = "Vector", skip_serializing_if = "Option::is_none")]
    vector: Option<Value>,
    #[serde(rename = "FullText", skip_serializing_if = "Option::is_none")]
    fulltext: Option<schema::FullTextIndexDescription>,
    #[serde(
        rename = "BuildInBackground",
        skip_serializing_if = "std::ops::Not::not"
    )]
    build_in_background: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct GoIndexedField {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Descending", default)]
    descending: bool,
}

/// Go's ordered kind configuration as the server sends it: a listing omits
/// `Fields`, a create response carries them.
#[derive(Debug, Serialize, Deserialize)]
struct GoOrderedIndexDescription {
    #[serde(rename = "Unique", default)]
    unique: bool,
    #[serde(rename = "Fields", default, skip_serializing_if = "Option::is_none")]
    fields: Option<Vec<GoIndexedField>>,
}

/// Go's vector kind configuration, `Fields` first as Go declares it.
#[derive(Debug, Serialize, Deserialize)]
struct GoVectorIndexDescription {
    #[serde(rename = "Fields", default, skip_serializing_if = "Option::is_none")]
    fields: Option<Vec<String>>,
    #[serde(flatten)]
    configuration: schema::VectorIndexDescription,
}

#[derive(Debug)]
enum GoIndexKind {
    Ordered(GoOrderedIndexDescription),
    Vector(GoVectorIndexDescription),
    FullText(schema::FullTextIndexDescription),
}

#[derive(Debug, Deserialize)]
struct GoIndexDescriptionWire {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "ID", default)]
    id: u32,
    #[serde(rename = "Fields")]
    fields: Vec<GoIndexedField>,
    #[serde(rename = "Kind", default)]
    kind: u8,
    #[serde(rename = "KindDescription", default)]
    kind_description: Option<Value>,
    #[serde(rename = "Unique", default)]
    unique: bool,
}

/// Go's index description as `POST /collections/{name}/indexes` and the
/// listings return it. Serialized in Go's field order: `serde_json::Map`
/// sorts keys, so a `Value` would print them alphabetically.
#[derive(Debug)]
pub struct GoIndexDescription {
    name: String,
    id: u32,
    fields: Vec<GoIndexedField>,
    kind: GoIndexKind,
    unique: bool,
}

impl Serialize for GoIndexDescription {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut output = serializer.serialize_struct("IndexDescription", 6)?;
        output.serialize_field("Name", &self.name)?;
        output.serialize_field("ID", &self.id)?;
        output.serialize_field("Fields", &self.fields)?;
        match &self.kind {
            GoIndexKind::Ordered(configuration) => {
                output.serialize_field("Kind", &0u8)?;
                output.serialize_field("KindDescription", configuration)?;
            }
            GoIndexKind::Vector(configuration) => {
                output.serialize_field("Kind", &1u8)?;
                output.serialize_field("KindDescription", configuration)?;
            }
            GoIndexKind::FullText(configuration) => {
                output.serialize_field("Kind", &2u8)?;
                output.serialize_field("KindDescription", configuration)?;
            }
        }
        output.serialize_field("Unique", &self.unique)?;
        output.end()
    }
}

impl<'de> Deserialize<'de> for GoIndexDescription {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = GoIndexDescriptionWire::deserialize(deserializer)?;
        let kind = match wire.kind {
            0 => GoIndexKind::Ordered(
                serde_json::from_value(
                    wire.kind_description
                        .unwrap_or_else(|| serde_json::json!({"Unique": wire.unique})),
                )
                .map_err(serde::de::Error::custom)?,
            ),
            1 => GoIndexKind::Vector(
                serde_json::from_value(wire.kind_description.unwrap_or(Value::Null))
                    .map_err(serde::de::Error::custom)?,
            ),
            2 => GoIndexKind::FullText(
                serde_json::from_value(wire.kind_description.unwrap_or(Value::Null))
                    .map_err(serde::de::Error::custom)?,
            ),
            kind => {
                return Err(serde::de::Error::custom(format!(
                    "unknown index kind: {kind}"
                )))
            }
        };
        Ok(Self {
            name: wire.name,
            id: wire.id,
            fields: wire.fields,
            kind,
            unique: wire.unique,
        })
    }
}

/// One listed index as Go prints it: the collection, the description, and
/// the build state, in that order.
#[derive(Debug, Serialize, Deserialize)]
pub struct GoListedIndex {
    #[serde(rename = "CollectionName")]
    pub collection_name: String,
    #[serde(rename = "Description")]
    pub description: GoIndexDescription,
    #[serde(rename = "Execution")]
    pub execution: defra_core::ActionExecution,
}

impl GoIndexDescription {
    fn into_info(self, collection: &str) -> IndexInfo {
        let kind = match self.kind {
            GoIndexKind::Ordered(_) => None,
            GoIndexKind::Vector(configuration) => {
                Some(schema::IndexKind::Vector(configuration.configuration))
            }
            GoIndexKind::FullText(configuration) => {
                Some(schema::IndexKind::FullText(configuration))
            }
        };
        IndexInfo {
            name: self.name,
            collection: collection.to_string(),
            fields: self
                .fields
                .into_iter()
                .map(|field| IndexFieldInfo {
                    name: field.name,
                    direction: Some(if field.descending { "DESC" } else { "ASC" }.to_string()),
                })
                .collect(),
            unique: self.unique,
            kind,
        }
    }
}

/// Index info from list/create
#[derive(Debug, Deserialize, Serialize)]
pub struct IndexInfo {
    /// Index name
    #[serde(rename = "name", alias = "Name")]
    pub name: String,

    /// Collection name
    #[serde(rename = "collection", alias = "Collection")]
    pub collection: String,

    /// Fields in the index
    #[serde(rename = "fields", alias = "Fields")]
    pub fields: Vec<IndexFieldInfo>,

    /// Whether the index is unique
    #[serde(rename = "unique", alias = "Unique", default)]
    pub unique: bool,

    /// Kind-specific configuration, absent for an ordinary index.
    ///
    /// Without this the client parsed the server's response into a struct that
    /// had nowhere to put it, so `index list` printed a vector index as an
    /// ordinary one: the same silent downgrade the wire envelope exists to
    /// prevent, one layer above the wire.
    #[serde(
        rename = "kind",
        alias = "Kind",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub kind: Option<schema::IndexKind>,
}

/// Index field info
#[derive(Debug, Deserialize, Serialize)]
pub struct IndexFieldInfo {
    /// Field name
    #[serde(rename = "name", alias = "Name")]
    pub name: String,

    /// Sort direction (ASC or DESC)
    #[serde(rename = "direction", alias = "Direction", default)]
    pub direction: Option<String>,
}

impl HttpClient {
    /// Create an index on `collection`, in transaction `txn` when given.
    pub async fn index_create(
        &self,
        txn: Option<&str>,
        collection: &str,
        fields: &[String],
        name: Option<&str>,
        unique: bool,
        vector: Option<schema::VectorIndexDescription>,
    ) -> Result<IndexInfo> {
        self.index_create_with_build_mode(
            txn, collection, fields, name, unique, vector, None, false,
        )
        .await
    }

    /// Create an index and optionally return while its backfill runs.
    #[allow(clippy::too_many_arguments)]
    pub async fn index_create_with_build_mode(
        &self,
        txn: Option<&str>,
        collection: &str,
        fields: &[String],
        name: Option<&str>,
        unique: bool,
        vector: Option<schema::VectorIndexDescription>,
        fulltext: Option<schema::FullTextIndexDescription>,
        build_in_background: bool,
    ) -> Result<IndexInfo> {
        let vector = vector.map(serde_json::to_value).transpose()?;
        self.index_create_vector_with_build_mode(
            txn,
            collection,
            fields,
            name,
            unique,
            vector,
            fulltext,
            build_in_background,
        )
        .await
    }

    /// [`Self::index_create`] with the vector configuration left as JSON, so a
    /// caller can exercise the server's validation of its own wire shape.
    pub async fn index_create_vector_value(
        &self,
        txn: Option<&str>,
        collection: &str,
        fields: &[String],
        name: Option<&str>,
        unique: bool,
        vector: Option<Value>,
    ) -> Result<IndexInfo> {
        self.index_create_vector_with_build_mode(
            txn, collection, fields, name, unique, vector, None, false,
        )
        .await
    }

    /// [`Self::index_create`] with the vector configuration left as JSON and
    /// an explicit backfill mode.
    #[allow(clippy::too_many_arguments)]
    pub async fn index_create_vector_with_build_mode(
        &self,
        txn: Option<&str>,
        collection: &str,
        fields: &[String],
        name: Option<&str>,
        unique: bool,
        vector: Option<Value>,
        fulltext: Option<schema::FullTextIndexDescription>,
        build_in_background: bool,
    ) -> Result<IndexInfo> {
        let fields = fields
            .iter()
            .map(|name| schema::IndexedFieldDescription {
                name: name.clone(),
                descending: false,
            })
            .collect::<Vec<_>>();
        let response = self
            .index_create_description_with_build_mode(
                txn,
                collection,
                &fields,
                name,
                unique,
                vector,
                fulltext,
                build_in_background,
            )
            .await?;
        Ok(response.into_info(collection))
    }

    /// The unmodified create response, including its assigned ID and kind fields.
    #[allow(clippy::too_many_arguments)]
    pub async fn index_create_description_with_build_mode(
        &self,
        txn: Option<&str>,
        collection: &str,
        fields: &[schema::IndexedFieldDescription],
        name: Option<&str>,
        unique: bool,
        vector: Option<Value>,
        fulltext: Option<schema::FullTextIndexDescription>,
        build_in_background: bool,
    ) -> Result<GoIndexDescription> {
        let request = GoIndexCreateRequest {
            name: name.map(|s| s.to_string()),
            fields,
            unique,
            vector,
            fulltext,
            build_in_background,
        };
        let path = format!("collections/{}/indexes", encode(collection));
        let body = serde_json::to_string(&request)?;
        self.send(Method::POST, &path, &[], Some(body), txn)
            .await?
            .json()
            .await
    }

    pub async fn index_list(&self, collection: Option<&str>) -> Result<Vec<IndexInfo>> {
        match collection {
            Some(col) => {
                let url = format!(
                    "{}/api/v0/collections/{}/indexes",
                    self.base_url,
                    encode(col)
                );
                let results: Vec<GoListedIndex> = self.request_json("GET", &url, None).await?;
                Ok(results
                    .into_iter()
                    .map(|result| result.description.into_info(col))
                    .collect())
            }
            None => {
                let url = format!("{}/api/v0/collections/indexes", self.base_url);
                let grouped: BTreeMap<String, Vec<GoListedIndex>> =
                    self.request_json("GET", &url, None).await?;
                Ok(grouped
                    .into_iter()
                    .flat_map(|(col, results)| {
                        results
                            .into_iter()
                            .map(move |result| result.description.into_info(&col))
                    })
                    .collect())
            }
        }
    }

    /// Collection `collection`'s indexes as the node answers and Go prints
    /// them: `[{CollectionName, Description, Execution}]`, in Go's field order.
    pub async fn index_listing(
        &self,
        txn: Option<&str>,
        collection: &str,
    ) -> Result<Vec<GoListedIndex>> {
        let path = format!("collections/{}/indexes", encode(collection));
        self.send(Method::GET, &path, &[], None, txn)
            .await?
            .json()
            .await
    }

    /// Every collection's indexes as Go prints `index list` without a
    /// collection: an object keyed by collection name.
    pub async fn index_listing_all(
        &self,
        txn: Option<&str>,
    ) -> Result<BTreeMap<String, Vec<GoListedIndex>>> {
        self.send(Method::GET, "collections/indexes", &[], None, txn)
            .await?
            .json()
            .await
    }

    /// Delete index `name` of `collection`, in transaction `txn` when given.
    pub async fn index_delete(
        &self,
        txn: Option<&str>,
        collection: &str,
        name: &str,
    ) -> Result<()> {
        let path = format!(
            "collections/{}/indexes/{}",
            encode(collection),
            encode(name)
        );
        self.send(Method::DELETE, &path, &[], None, txn)
            .await
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::GoIndexDescription;

    #[test]
    fn an_ordered_response_keeps_the_legacy_sdk_projection() {
        let served = json!({
            "Name": "Book_title_ASC",
            "ID": 1,
            "Fields": [{"Name": "title", "Descending": false}],
            "Kind": 0,
            "KindDescription": {"Unique": false, "Fields": [{"Name": "title", "Descending": false}]},
            "Unique": false
        });

        let description: GoIndexDescription = serde_json::from_value(served).unwrap();
        let printed = serde_json::to_value(description.into_info("Book")).unwrap();

        assert_eq!(
            printed,
            json!({
                "name": "Book_title_ASC",
                "collection": "Book",
                "fields": [{"name": "title", "direction": "ASC"}],
                "unique": false
            })
        );
    }

    #[test]
    fn a_kind_specific_create_response_keeps_its_kind() {
        let served = json!({
            "Name": "Note_embedding_ASC",
            "ID": 1,
            "Fields": [{"Name": "embedding", "Descending": false}],
            "Kind": 1,
            "KindDescription": {
                "Fields": ["embedding"],
                "Algorithm": "HNSW",
                "Metric": "COSINE",
                "Dimensions": 8,
                "HNSW": {"M": 16, "EfConstruction": 128, "EfSearch": 64}
            },
            "Unique": false
        });

        let description: GoIndexDescription = serde_json::from_value(served).unwrap();
        let printed = serde_json::to_value(description.into_info("Note")).unwrap();

        assert_eq!(printed["kind"]["Kind"], 1);
        assert_eq!(printed["kind"]["KindDescription"]["Algorithm"], "HNSW");
        assert_eq!(printed["fields"][0]["direction"], "ASC");
    }
}
