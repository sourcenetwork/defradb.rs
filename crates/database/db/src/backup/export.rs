use std::sync::Arc;

use acp::nac::NodePermission;
use serde_json::{Map, Value as JsonValue};

use storage::corekv::Store;

use super::{classify_schema_fields, BackupError};
use crate::{DevelopmentOperation, DB};

/// [`export_database_as`] in [`defra_core::RequestContext::ambient`].
pub async fn export_database<S>(
    database: &Arc<DB<S>>,
    runner: &Arc<dyn query::QueryExecutor>,
    collections: &[String],
    pretty: bool,
) -> crate::Result<String>
where
    S: Store,
{
    export_database_as(
        &defra_core::RequestContext::ambient(),
        database,
        runner,
        collections,
        pretty,
    )
    .await
}

/// Go's `BasicExport`: the documents of `collections` (every collection when
/// empty) as the JSON a backup file holds, read as the identity acting in
/// `context`, which needs the `DocumentRead` node permission. Only a database
/// in development mode exports, whatever the caller. The caller writes the
/// file.
///
/// Three-phase export:
/// - Phase 1: Query all docs, compute initial _docIDNew (including FK fields)
/// - Phase 2: Remap FK values to _docIDNew and recompute _docIDNew
/// - Phase 3: Build export output
pub async fn export_database_as<S>(
    context: &defra_core::RequestContext,
    database: &Arc<DB<S>>,
    runner: &Arc<dyn query::QueryExecutor>,
    collections: &[String],
    pretty: bool,
) -> crate::Result<String>
where
    S: Store,
{
    database.require_development(DevelopmentOperation::BackupExport)?;
    database
        .check_node_access_as(context, NodePermission::DocumentRead)
        .await?;
    export(context, database, runner, collections, pretty)
        .await
        .map_err(|error| match error {
            crate::Error::Other(message) => BackupError::Export(message).into(),
            error => error,
        })
}

async fn export<S>(
    context: &defra_core::RequestContext,
    database: &Arc<DB<S>>,
    runner: &Arc<dyn query::QueryExecutor>,
    collections: &[String],
    pretty: bool,
) -> crate::Result<String>
where
    S: Store,
{
    let identity = context
        .identity()
        .map(identity::Did::new)
        .transpose()
        .map_err(|e| format!("invalid identity: {e}"))?;
    let all_names = database
        .list_collections()
        .map_err(|e| format!("failed to list collections: {}", e))?;

    let filtered_names: Vec<String> = if collections.is_empty() {
        all_names
    } else {
        for name in collections {
            if !all_names.contains(name) {
                return Err(crate::Error::Other(format!(
                    "failed to get collection: collection not found. Name: {}",
                    name
                )));
            }
        }
        collections.to_vec()
    };
    let filtered_names = with_chunk_collections(database, filtered_names)?;

    // Sort collections by collection_id (CID) to match Go's ordering.
    let mut name_cid_pairs: Vec<(String, String)> = Vec::new();
    for name in &filtered_names {
        let col = database
            .get_collection(name)
            .map_err(|e| format!("failed to get collection '{}': {}", name, e))?
            .ok_or_else(|| {
                format!(
                    "failed to get collection: collection not found. Name: {}",
                    name
                )
            })?;
        name_cid_pairs.push((name.clone(), col.schema().collection_id.clone()));
    }
    name_cid_pairs.sort_by(|a, b| a.1.cmp(&b.1));
    let collection_names: Vec<String> = name_cid_pairs.into_iter().map(|(n, _)| n).collect();

    let mut all_collections: Vec<CollectionData> = Vec::new();

    // Phase 1: Query all docs
    for name in &collection_names {
        let collection = database
            .get_collection(name)
            .map_err(|e| format!("failed to get collection '{}': {}", name, e))?
            .ok_or_else(|| {
                format!(
                    "failed to get collection: collection not found. Name: {}",
                    name
                )
            })?;

        let schema = collection.schema().clone();
        // Import rebuilds `@chunk` collections from the parents' text, so
        // only their vectors are kept: a restore needs no model for them.
        if schema.is_generated() {
            if !schema.vector_embeddings.is_empty() {
                let docs = chunk_vectors(runner, context, &identity, name, &schema).await?;
                all_collections.push(CollectionData {
                    name: name.clone(),
                    docs: docs
                        .into_iter()
                        .map(|doc_map| DocEntry { doc_map })
                        .collect(),
                });
            }
            continue;
        }
        let fields = classify_schema_fields(&schema);

        let mut query_parts = vec!["_docID".to_string()];
        let mut relation_field_names: Vec<String> = Vec::new();
        let mut fk_field_names: Vec<String> = Vec::new();
        let mut self_ref_candidate_fks: Vec<String> = Vec::new();

        for field in &fields {
            if field.is_relation {
                if !field.is_array && field.is_primary {
                    query_parts.push(format!("{} {{ _docID }}", field.name));
                    relation_field_names.push(field.name.clone());
                    let fk_name = format!("_{}ID", field.name);
                    fk_field_names.push(fk_name.clone());
                    if field.is_self_ref {
                        self_ref_candidate_fks.push(fk_name);
                    }
                }
            } else {
                query_parts.push(field.name.clone());
            }
        }

        let query = format!("{{ {} {{ {} }} }}", name, query_parts.join(" "));

        let request = query::QueryRequest::new(query)
            .with_context(context.clone())
            .with_identity(identity.clone());
        let response = runner.execute(request).await;

        if !response.errors.is_empty() {
            let errs: Vec<String> = response.errors.iter().map(|e| e.message.clone()).collect();
            return Err(crate::Error::Other(format!(
                "query errors for '{}': {}",
                name,
                errs.join("; ")
            )));
        }

        let docs = response
            .data
            .and_then(|mut data| {
                data.as_object_mut()
                    .and_then(|obj| obj.remove(name.as_str()))
            })
            .and_then(|v| match v {
                JsonValue::Array(arr) => Some(arr),
                _ => None,
            })
            .unwrap_or_default();

        let mut doc_entries = Vec::with_capacity(docs.len());
        let mut budget = workers::Budget::new(64);
        for doc in docs {
            budget.spend(1).await;
            let mut doc_map = match doc {
                JsonValue::Object(m) => m,
                _ => continue,
            };

            // Transform relation fields: {author: {_docID: "..."}} → {_authorID: "..."}
            for rel_name in &relation_field_names {
                if let Some(related) = doc_map.remove(rel_name) {
                    if related.is_null() {
                        continue;
                    }
                    if let Some(related_id) = related.get("_docID") {
                        let fk_name = format!("_{}ID", rel_name);
                        doc_map.insert(fk_name, related_id.clone());
                    }
                }
            }

            let own_doc_id = doc_map
                .get("_docID")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            // Detect document-level self-references
            let mut self_ref_excludes: Vec<String> = Vec::new();
            for fk_name in &self_ref_candidate_fks {
                if let Some(fk_value) = doc_map.get(fk_name).and_then(|v| v.as_str()) {
                    if fk_value == own_doc_id {
                        self_ref_excludes.push(fk_name.clone());
                    }
                }
            }

            // Identity is genesis-CID-derived and cannot be recomputed from
            // field values: `_docIDNew` is the document's current identity
            // (Go v1.0.0 backup format), and the import registers it as an
            // alias of the freshly derived identity.
            doc_map.insert(
                "_docIDNew".to_string(),
                JsonValue::String(own_doc_id.clone()),
            );

            doc_map.retain(|_, v| !v.is_null());

            doc_entries.push(DocEntry { doc_map });
        }

        all_collections.push(CollectionData {
            name: name.clone(),
            docs: doc_entries,
        });
    }

    // Phase 2: Build export output directly into a single buffer to avoid
    // intermediate per-collection strings and final whole-output copies.
    let json_output = format_export_collections(all_collections, pretty).await?;

    Ok(json_output)
}

struct DocEntry {
    doc_map: Map<String, JsonValue>,
}

struct CollectionData {
    name: String,
    docs: Vec<DocEntry>,
}

/// Serialize `all_collections` into the backup JSON string, yielding
/// cooperatively across documents while matching the exact compact and pretty
/// formatting of the backup format (for 0, 1, or many collections).
async fn format_export_collections(
    all_collections: Vec<CollectionData>,
    pretty: bool,
) -> Result<String, String> {
    let mut out = Vec::new();
    let mut doc_buf = Vec::new();
    let mut budget = workers::Budget::new(64);

    if pretty {
        out.extend_from_slice(b"{\n");
    } else {
        out.push(b'{');
    }

    for (col_idx, col_data) in all_collections.into_iter().enumerate() {
        if pretty {
            if col_idx > 0 {
                out.extend_from_slice(b",\n");
            }
            out.extend_from_slice(b"\n  ");
            serde_json::to_writer(&mut out, &col_data.name)
                .map_err(|e| format!("failed to serialize collection name: {}", e))?;
            out.extend_from_slice(b": [");
            if !col_data.docs.is_empty() {
                out.push(b'\n');
                for (index, entry) in col_data.docs.into_iter().enumerate() {
                    budget.spend(1).await;
                    if index > 0 {
                        out.extend_from_slice(b",\n");
                    }
                    doc_buf.clear();
                    serde_json::to_writer_pretty(&mut doc_buf, &JsonValue::Object(entry.doc_map))
                        .map_err(|e| format!("failed to pretty print: {}", e))?;
                    for (line_idx, line) in doc_buf.split(|&b| b == b'\n').enumerate() {
                        if line_idx > 0 {
                            out.push(b'\n');
                        }
                        out.extend_from_slice(b"    ");
                        out.extend_from_slice(line);
                    }
                }
                out.extend_from_slice(b"\n  ]");
            } else {
                out.push(b']');
            }
        } else {
            if col_idx > 0 {
                out.push(b',');
            }
            serde_json::to_writer(&mut out, &col_data.name)
                .map_err(|e| format!("failed to serialize collection name: {}", e))?;
            out.extend_from_slice(b":[");
            for (index, entry) in col_data.docs.into_iter().enumerate() {
                budget.spend(1).await;
                if index > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut out, &JsonValue::Object(entry.doc_map))
                    .map_err(|e| format!("failed to serialize docs: {}", e))?;
            }
            out.push(b']');
        }
    }

    if pretty {
        out.extend_from_slice(b"\n}");
    } else {
        out.push(b'}');
    }

    String::from_utf8(out).map_err(|e| format!("export JSON is not valid UTF-8: {}", e))
}

/// `names` with the chunk collection of every chunked field they hold, so a
/// parent's export keeps its chunk vectors.
fn with_chunk_collections<S>(
    database: &Arc<DB<S>>,
    mut names: Vec<String>,
) -> Result<Vec<String>, String>
where
    S: Store,
{
    let mut chunk_collections = Vec::new();
    for name in &names {
        let Some(collection) = database
            .get_collection(name)
            .map_err(|e| format!("failed to get collection '{}': {}", name, e))?
        else {
            continue;
        };
        let schema = collection.schema();
        for chunked in &schema.chunked_fields {
            chunk_collections.push(chunked.collection(&schema.name));
        }
    }
    for name in chunk_collections {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

/// Each current chunk's parent, `sourceCID` and text with its vectors, once per parent and text.
async fn chunk_vectors(
    runner: &Arc<dyn query::QueryExecutor>,
    context: &defra_core::RequestContext,
    identity: &Option<identity::Did>,
    name: &str,
    schema: &schema::CollectionVersion,
) -> Result<Vec<Map<String, JsonValue>>, String> {
    let vectors: Vec<&str> = schema
        .vector_embeddings
        .iter()
        .map(|embedding| embedding.field_name.as_str())
        .collect();
    // A restore answers each text once, so peers that embedded the same text
    // differently keep the vector of the lowest `_docID`, the same every export.
    let query = format!(
        "{{ {}(order: {{_docID: ASC}}) {{ {} {} {} {} }} }}",
        name,
        schema::CHUNK_SOURCE_ID_FIELD,
        schema::CHUNK_SOURCE_CID_FIELD,
        schema::CHUNK_TEXT_FIELD,
        vectors.join(" ")
    );
    let request = query::QueryRequest::new(query)
        .with_context(context.clone())
        .with_identity(identity.clone());
    let response = runner.execute(request).await;
    if !response.errors.is_empty() {
        let errs: Vec<String> = response.errors.iter().map(|e| e.message.clone()).collect();
        return Err(format!("query errors for '{}': {}", name, errs.join("; ")));
    }
    let mut seen = rapidhash::RapidHashSet::default();
    let mut docs = Vec::new();
    let mut budget = workers::Budget::new(64);
    for doc in response
        .data
        .and_then(|mut data| data.as_object_mut().and_then(|obj| obj.remove(name)))
        .and_then(|v| match v {
            JsonValue::Array(arr) => Some(arr),
            _ => None,
        })
        .into_iter()
        .flatten()
    {
        budget.spend(1).await;
        let JsonValue::Object(mut doc_map) = doc else {
            continue;
        };
        doc_map.retain(|_, v| !v.is_null());
        let field = |doc: &Map<String, JsonValue>, name: &str| {
            doc.get(name)
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string()
        };
        let has_vector = vectors.iter().any(|vector| doc_map.contains_key(*vector));
        let key = (
            field(&doc_map, schema::CHUNK_SOURCE_ID_FIELD),
            field(&doc_map, schema::CHUNK_TEXT_FIELD),
        );
        if has_vector && !key.1.is_empty() && seen.insert(key) {
            docs.push(doc_map);
        }
    }
    // A stable order keeps two exports of the same data byte for byte equal.
    docs.sort_by_key(|doc| {
        let field = |name: &str| {
            doc.get(name)
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string()
        };
        (
            field(schema::CHUNK_TEXT_FIELD),
            field(schema::CHUNK_SOURCE_ID_FIELD),
        )
    });
    Ok(docs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn doc(fields: JsonValue) -> DocEntry {
        let JsonValue::Object(doc_map) = fields else {
            panic!("expected object");
        };
        DocEntry { doc_map }
    }

    #[test]
    fn format_export_matches_exact_compact_and_pretty_bytes() {
        workers::block_on(async {
            // 0 collections
            assert_eq!(
                format_export_collections(vec![], false).await.unwrap(),
                "{}"
            );
            assert_eq!(
                format_export_collections(vec![], true).await.unwrap(),
                "{\n\n}"
            );

            // 1 empty collection
            assert_eq!(
                format_export_collections(
                    vec![CollectionData {
                        name: "Alpha".into(),
                        docs: vec![],
                    }],
                    false,
                )
                .await
                .unwrap(),
                r#"{"Alpha":[]}"#
            );
            assert_eq!(
                format_export_collections(
                    vec![CollectionData {
                        name: "Alpha".into(),
                        docs: vec![],
                    }],
                    true,
                )
                .await
                .unwrap(),
                "{\n\n  \"Alpha\": []\n}"
            );

            // 1 populated collection
            assert_eq!(
                format_export_collections(
                    vec![CollectionData {
                        name: "Alpha".into(),
                        docs: vec![doc(json!({ "_docID": "bae-1", "name": "a" }))],
                    }],
                    false,
                )
                .await
                .unwrap(),
                r#"{"Alpha":[{"_docID":"bae-1","name":"a"}]}"#
            );
            assert_eq!(
                format_export_collections(
                    vec![CollectionData {
                        name: "Alpha".into(),
                        docs: vec![doc(json!({ "_docID": "bae-1", "name": "a" }))],
                    }],
                    true,
                )
                .await
                .unwrap(),
                "{\n\n  \"Alpha\": [\n    {\n      \"_docID\": \"bae-1\",\n      \"name\": \"a\"\n    }\n  ]\n}"
            );

            // 2 collections (one populated, one empty)
            assert_eq!(
                format_export_collections(
                    vec![
                        CollectionData {
                            name: "Alpha".into(),
                            docs: vec![doc(json!({ "_docID": "bae-1" }))],
                        },
                        CollectionData {
                            name: "Beta".into(),
                            docs: vec![],
                        },
                    ],
                    false,
                )
                .await
                .unwrap(),
                r#"{"Alpha":[{"_docID":"bae-1"}],"Beta":[]}"#
            );
            assert_eq!(
                format_export_collections(
                    vec![
                        CollectionData {
                            name: "Alpha".into(),
                            docs: vec![doc(json!({ "_docID": "bae-1" }))],
                        },
                        CollectionData {
                            name: "Beta".into(),
                            docs: vec![],
                        },
                    ],
                    true,
                )
                .await
                .unwrap(),
                "{\n\n  \"Alpha\": [\n    {\n      \"_docID\": \"bae-1\"\n    }\n  ],\n\n  \"Beta\": []\n}"
            );
        })
        .unwrap()
    }
}
