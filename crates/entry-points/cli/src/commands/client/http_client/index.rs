//! Index HTTP client methods

use std::collections::BTreeMap;

use net::http::Method;
use serde::{Deserialize, Serialize};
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

/// Go's index description as `POST /collections/{name}/indexes` returns it.
#[derive(Debug, Deserialize)]
struct GoIndexDescription {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Fields")]
    fields: Vec<GoIndexedField>,
    #[serde(rename = "Unique", default)]
    unique: bool,
    #[serde(flatten)]
    kind: schema::IndexKind,
}

#[derive(Debug, Deserialize)]
struct GoListIndexesResult {
    #[serde(rename = "Description")]
    description: GoIndexDescription,
}

impl GoIndexDescription {
    fn into_info(self, collection: &str) -> IndexInfo {
        let kind = match self.kind {
            schema::IndexKind::Ordered(_) => None,
            kind => Some(kind),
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
        let created: GoIndexDescription = serde_json::from_value(response)?;
        Ok(created.into_info(collection))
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
    ) -> Result<Value> {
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
        let created: serde_json::Map<String, Value> = self
            .send(Method::POST, &path, &[], Some(body), txn)
            .await?
            .json()
            .await?;
        Ok(Value::Object(created))
    }

    pub async fn index_list(&self, collection: Option<&str>) -> Result<Vec<IndexInfo>> {
        match collection {
            Some(col) => {
                let url = format!(
                    "{}/api/v0/collections/{}/indexes",
                    self.base_url,
                    encode(col)
                );
                let results: Vec<GoListIndexesResult> =
                    self.request_json("GET", &url, None).await?;
                Ok(results
                    .into_iter()
                    .map(|result| result.description.into_info(col))
                    .collect())
            }
            None => {
                let url = format!("{}/api/v0/collections/indexes", self.base_url);
                let grouped: BTreeMap<String, Vec<GoListIndexesResult>> =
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

    /// Collection `collection`'s indexes as the node answers: Go's
    /// `[{Description, Execution}]`, the build state included.
    pub async fn index_listing(
        &self,
        txn: Option<&str>,
        collection: &str,
    ) -> Result<serde_json::Value> {
        let path = format!("collections/{}/indexes", encode(collection));
        self.send(Method::GET, &path, &[], None, txn)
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
