use rapidhash::{RapidHashMap, RapidHashSet};
use std::sync::Arc;

use acp::nac::NodePermission;
use document::Document;
use query::documents::{self, AddOptions};
use query::{KnownInputs, QueryRequest};
use serde_json::{Map, Value as JsonValue};

use storage::corekv::Store;

use super::alias::{self, Saved, ALIAS_TAKEN};
use super::batch::{Batch, Gathered};
use super::classify_schema_fields;
use super::host::{ImportHost, RunnerHost};
use super::BackupError;
use crate::{DevelopmentOperation, DB};

/// Statistics from a backup import operation.
#[derive(Debug, Clone, Default)]
pub struct ImportStats {
    pub documents_imported: u64,
    pub collections_affected: Vec<String>,
}

/// A relation field whose target could not be resolved when its document
/// was imported (forward reference); applied after all imports.
struct PendingRelation {
    collection_name: String,
    doc_id: String,
    fk_name: String,
    imported_doc_id: String,
}

/// What the import has saved so far.
#[derive(Default)]
struct Imported {
    documents: u64,
    collections: RapidHashSet<String>,
    /// The file's IDs, each mapped to the new ID of the document it names.
    doc_ids: RapidHashMap<String, String>,
    relations: Vec<PendingRelation>,
}

/// The collection the documents being gathered belong to.
struct Target {
    name: String,
    short_id: u32,
}

/// [`import_database_as`] in [`defra_core::RequestContext::ambient`], with
/// every write sent to `runner`.
pub async fn import_database<S>(
    database: &Arc<DB<S>>,
    runner: &Arc<dyn query::QueryExecutor>,
    data: &str,
) -> crate::Result<ImportStats>
where
    S: Store + 'static,
{
    import_database_as(
        &defra_core::RequestContext::ambient(),
        database,
        &RunnerHost::new(Arc::clone(runner)),
        data,
    )
    .await
}

/// Import documents from a JSON string into the database.
///
/// The data must be a JSON object mapping collection names to arrays of documents:
/// ```json
/// {
///     "User": [{"_docID": "...", "_docIDNew": "...", "name": "John", "age": 30}],
///     "Address": [{"_docID": "...", "_docIDNew": "...", "street": "...", "city": "..."}]
/// }
/// ```
///
/// Imported documents receive fresh genesis-CID-derived DocIDs. The file's
/// `_docID`/`_docIDNew` values are registered as aliases of the new
/// identity and relation fields are remapped through them, matching Go
/// v1.0.0's import behavior.
///
/// Only a database in development mode imports, whatever the caller.
/// `context` is the caller, checked for `DocumentUpdate` node access. Every
/// create and relation patch is a request sent through `host`, the request
/// path of the edge the import came in by, so it is written exactly as a
/// create through that edge would be. Consecutive documents of a collection
/// are saved together, each save all or nothing; a refused save is redone
/// one document at a time, so a failure stops the import with every
/// document before the one refused kept.
pub async fn import_database_as<S>(
    context: &defra_core::RequestContext,
    database: &Arc<DB<S>>,
    host: &dyn ImportHost,
    data: &str,
) -> crate::Result<ImportStats>
where
    S: Store + 'static,
{
    database.require_development(DevelopmentOperation::BackupImport)?;
    import(context, database, host, data)
        .await
        .map_err(|error| match error {
            crate::Error::Other(message) => BackupError::Import(message).into(),
            error => error,
        })
}

async fn import<S>(
    context: &defra_core::RequestContext,
    database: &Arc<DB<S>>,
    host: &dyn ImportHost,
    data: &str,
) -> crate::Result<ImportStats>
where
    S: Store + 'static,
{
    let parsed: JsonValue = serde_json::from_str(data).map_err(BackupError::ImportJson)?;

    let root = match parsed.as_object() {
        Some(obj) => obj,
        None => {
            return Err(crate::Error::Other(
                "invalid JSON: expected JSON object at root, got array or primitive".to_string(),
            ));
        }
    };

    let (checked, caller) = (Arc::clone(database), context.clone());
    host.on_db(Box::new(move || {
        Box::pin(async move {
            checked
                .check_node_access_as(&caller, NodePermission::DocumentUpdate)
                .await
                .map_err(|error| crate::Error::Other(error.to_string()))
        })
    }))
    .await?;

    let known = known_vectors(database, root)?;
    let mut imported = Imported::default();
    let mut batch = Batch::default();

    for (collection_name, docs_value) in root {
        let collection = database
            .get_collection(collection_name)
            .map_err(|e| format!("failed to get collection: {}", e))?
            .ok_or_else(|| {
                format!(
                    "failed to get collection: collection not found. Name: {}",
                    collection_name
                )
            })?;
        let target = Target {
            name: collection_name.clone(),
            short_id: collection.resolved_root_id(),
        };

        let schema = collection.schema();
        // `@chunk` collections are rebuilt from the parents' text, not
        // imported. Their vectors were read before this loop.
        if schema.is_generated() {
            continue;
        }
        let fields = classify_schema_fields(schema);

        let relation_to_fk: Vec<(String, String)> = fields
            .iter()
            .filter(|f| f.is_relation && !f.is_array)
            .map(|f| (f.name.clone(), format!("_{}ID", f.name)))
            .collect();

        let docs = match docs_value.as_array() {
            Some(arr) => arr,
            None => {
                return Err(crate::Error::Other(format!(
                    "invalid JSON: expected JSON array for collection '{}', got object",
                    collection_name
                )));
            }
        };

        // Pre-validate all documents' field names before creating any
        let valid_field_names: Vec<&str> = schema.fields.iter().map(|f| f.name.as_str()).collect();
        for doc in docs {
            if let Some(doc_obj) = doc.as_object() {
                for key in doc_obj.keys() {
                    if key == "_docID" || key == "_docIDNew" {
                        continue;
                    }
                    if !valid_field_names.contains(&key.as_str()) {
                        return Err(crate::Error::Other(format!(
                            "failed to create document in '{}': the given field does not exist. Name: {}",
                            collection_name, key
                        )));
                    }
                }
            }
        }

        for doc in docs {
            let mut doc_map = match doc.as_object() {
                Some(m) => m.clone(),
                None => continue,
            };

            // The file's identities become aliases of the fresh
            // genesis-derived identity.
            let mut aliases: Vec<String> = Vec::new();
            for key in ["_docID", "_docIDNew"] {
                if let Some(JsonValue::String(alias)) = doc_map.remove(key) {
                    if !alias.is_empty() && !aliases.contains(&alias) {
                        aliases.push(alias);
                    }
                }
            }

            for (rel_name, fk_name) in &relation_to_fk {
                if let Some(value) = doc_map.remove(rel_name) {
                    if !value.is_null() {
                        doc_map.insert(fk_name.clone(), value);
                    }
                }
            }

            let targets: Vec<&str> = relation_to_fk
                .iter()
                .filter_map(|(_, fk_name)| doc_map.get(fk_name).and_then(JsonValue::as_str))
                .collect();
            if batch.must_save_before(&aliases, targets) {
                save(host, database, &known, &target, &mut batch, &mut imported).await?;
            }

            // Resolve relation targets through already-imported identities;
            // unresolved targets are stripped and applied after the import
            // completes (forward references).
            let mut deferred: Vec<(String, String)> = Vec::new();
            for (_, fk_name) in &relation_to_fk {
                let Some(target_id) = doc_map
                    .get(fk_name)
                    .and_then(JsonValue::as_str)
                    .map(str::to_string)
                else {
                    continue;
                };
                match imported.doc_ids.get(&target_id) {
                    Some(new_id) => {
                        doc_map.insert(fk_name.clone(), JsonValue::String(new_id.clone()));
                    }
                    None => {
                        doc_map.remove(fk_name);
                        deferred.push((fk_name.clone(), target_id));
                    }
                }
            }

            // Checked here so a value the schema refuses fails with the
            // import's own words. The documents gathered before it are saved
            // first: the import keeps every document before the one refused.
            if let Err(e) =
                Document::from_map(doc_map.clone().into_iter().collect(), schema.clone())
            {
                save(host, database, &known, &target, &mut batch, &mut imported).await?;
                return Err(crate::Error::Other(format!(
                    "failed to create document in '{}': {}",
                    collection_name, e
                )));
            }

            batch.push(Gathered {
                fields: doc_map,
                aliases,
                deferred,
            });
            if batch.is_full() {
                save(host, database, &known, &target, &mut batch, &mut imported).await?;
            }
        }
        save(host, database, &known, &target, &mut batch, &mut imported).await?;
    }

    for pending in std::mem::take(&mut imported.relations) {
        let target = imported
            .doc_ids
            .get(&pending.imported_doc_id)
            .cloned()
            .unwrap_or(pending.imported_doc_id);
        let mut patch = Map::new();
        patch.insert(pending.fk_name, JsonValue::String(target));
        documents::update(
            |mutation| host.run(QueryRequest::new(mutation)),
            &pending.collection_name,
            &pending.doc_id,
            &JsonValue::Object(patch),
        )
        .await
        .map_err(|e| {
            format!(
                "failed to update relation fields in '{}': {}",
                pending.collection_name, e
            )
        })?;
    }

    Ok(ImportStats {
        documents_imported: imported.documents,
        collections_affected: imported.collections.into_iter().collect(),
    })
}

/// Saves the gathered documents of `target` in one request through `host`,
/// then registers their aliases in one transaction.
///
/// A batch that is refused saved nothing, so its documents are then saved
/// one at a time, in file order, up to the one refused: the import keeps
/// every document before the first it cannot import, as one create per
/// document would.
async fn save<S>(
    host: &dyn ImportHost,
    database: &Arc<DB<S>>,
    known: &KnownInputs,
    target: &Target,
    batch: &mut Batch,
    imported: &mut Imported,
) -> crate::Result<()>
where
    S: Store + 'static,
{
    if batch.is_empty() {
        return Ok(());
    }
    let mut gathered = batch.take();
    let docs: Vec<JsonValue> = gathered
        .iter_mut()
        .map(|doc| JsonValue::Object(std::mem::take(&mut doc.fields)))
        .collect();
    match create(host, database, known, target, &gathered, &docs).await {
        Ok(ids) => record(host, database, target, gathered, ids, imported).await,
        Err(error) if gathered.len() == 1 => Err(error),
        Err(_) => {
            for (doc, fields) in gathered.into_iter().zip(&docs) {
                let one = vec![doc];
                let ids = create(
                    host,
                    database,
                    known,
                    target,
                    &one,
                    std::slice::from_ref(fields),
                )
                .await?;
                record(host, database, target, one, ids, imported).await?;
            }
            Ok(())
        }
    }
}

/// Checks that no file ID of `gathered` names a stored document, then
/// creates them, whose fields are `docs`, in one request: all or none.
/// Their new IDs, in order.
async fn create<S>(
    host: &dyn ImportHost,
    database: &Arc<DB<S>>,
    known: &KnownInputs,
    target: &Target,
    gathered: &[Gathered],
    docs: &[JsonValue],
) -> crate::Result<Vec<String>>
where
    S: Store + 'static,
{
    // The batch never holds one ID twice (`Batch::must_save_before`).
    let aliases: Vec<String> = gathered
        .iter()
        .flat_map(|doc| doc.aliases.iter().cloned())
        .collect();
    if !aliases.is_empty() {
        host.on_db(alias::check_free(database, aliases)).await?;
    }
    documents::save_many(
        |request| host.run(request.with_known_inputs(Arc::clone(known))),
        &target.name,
        docs,
        &AddOptions::default(),
    )
    .await
    .map_err(|error| create_error(&target.name, error.to_string()).into())
}

/// Registers the aliases of the created documents `gathered`, whose new IDs
/// are `ids`, in one transaction, and notes them as imported.
///
/// An alias another writer took since the check refuses the whole
/// registration, and the documents stay saved. Each document's aliases are
/// then registered on their own, so every other one still answers to its
/// file ID, and the import fails with the first refusal.
async fn record<S>(
    host: &dyn ImportHost,
    database: &Arc<DB<S>>,
    target: &Target,
    gathered: Vec<Gathered>,
    ids: Vec<String>,
    imported: &mut Imported,
) -> crate::Result<()>
where
    S: Store + 'static,
{
    let saved: Vec<Saved> = ids
        .iter()
        .zip(&gathered)
        .map(|(doc_id, doc)| Saved {
            doc_id: doc_id.clone(),
            aliases: doc.aliases.clone(),
        })
        .collect();
    let together = host
        .on_db(alias::register(database, target.short_id, saved.clone()))
        .await;
    if let Err(error) = together {
        if saved.len() == 1 {
            return Err(error);
        }
        let mut refused = None;
        for doc in saved {
            let alone = host
                .on_db(alias::register(database, target.short_id, vec![doc]))
                .await;
            if let Err(error) = alone {
                refused.get_or_insert(error);
            }
        }
        if let Some(error) = refused {
            return Err(error);
        }
    }

    for (doc_id, doc) in ids.into_iter().zip(gathered) {
        for alias in doc.aliases {
            imported.doc_ids.insert(alias, doc_id.clone());
        }
        for (fk_name, imported_doc_id) in doc.deferred {
            imported.relations.push(PendingRelation {
                collection_name: target.name.clone(),
                doc_id: doc_id.clone(),
                fk_name,
                imported_doc_id,
            });
        }
        imported.documents += 1;
    }
    imported.collections.insert(target.name.clone());
    Ok(())
}

/// A refused create in the import's words: an ID that names a stored
/// document is Go's alias error.
fn create_error(collection: &str, message: String) -> String {
    match message.contains("already exists") {
        true => ALIAS_TAKEN.to_string(),
        false => format!("failed to create document in '{collection}': {message}"),
    }
}

/// The embedding answers the file's chunk vectors give: each chunk's text,
/// asked of this node's model, answered with the vector the file holds.
fn known_vectors<S>(
    database: &Arc<DB<S>>,
    root: &Map<String, JsonValue>,
) -> Result<KnownInputs, String>
where
    S: Store + 'static,
{
    let mut known = RapidHashMap::default();
    for (collection_name, docs_value) in root {
        let Some(collection) = database
            .get_collection(collection_name)
            .map_err(|e| format!("failed to get collection: {}", e))?
        else {
            continue;
        };
        let schema = collection.schema();
        if !schema.is_generated() {
            continue;
        }
        let invalid =
            |why: String| format!("failed to import chunk vectors in '{collection_name}': {why}");
        let docs = docs_value
            .as_array()
            .ok_or_else(|| invalid("expected a JSON array".into()))?;
        for doc in docs {
            let doc_map = doc
                .as_object()
                .ok_or_else(|| invalid("expected a JSON object".into()))?;
            if let Some(key) = doc_map.keys().find(|key| {
                ![
                    schema::CHUNK_TEXT_FIELD,
                    schema::CHUNK_SOURCE_ID_FIELD,
                    schema::CHUNK_SOURCE_CID_FIELD,
                ]
                .contains(&key.as_str())
                    && !schema
                        .vector_embeddings
                        .iter()
                        .any(|embedding| embedding.field_name == **key)
            }) {
                return Err(format!(
                    "failed to create document in '{}': the given field does not exist. Name: {}",
                    collection_name, key
                ));
            }
            let text = doc_map
                .get(schema::CHUNK_TEXT_FIELD)
                .and_then(JsonValue::as_str)
                .ok_or_else(|| invalid("a chunk has no text".into()))?;
            // The chunk keeps the commit it names, so it keeps its `_docID`.
            if let (Some(parent), Some(source)) = (
                doc_map
                    .get(schema::CHUNK_SOURCE_ID_FIELD)
                    .and_then(JsonValue::as_str),
                doc_map
                    .get(schema::CHUNK_SOURCE_CID_FIELD)
                    .and_then(JsonValue::as_str),
            ) {
                let request = crate::chunk::source::imported_source_request(
                    collection.resolved_root_id(),
                    parent,
                    &chunk_split::hash::text_hash(text),
                );
                known.insert(request, Arc::from(source.as_bytes()));
            }
            let mut chunk = Document::new(collection.schema_arc());
            chunk
                .set(
                    schema::CHUNK_TEXT_FIELD,
                    document::NormalValue::String(text.to_string()),
                )
                .map_err(|e| invalid(e.to_string()))?;
            for embedding in &schema.vector_embeddings {
                let Some(vector) = doc_map.get(&embedding.field_name) else {
                    continue;
                };
                let vector: Vec<f64> = serde_json::from_value(vector.clone())
                    .map_err(|e| invalid(format!("{}: {e}", embedding.field_name)))?;
                // A node without a model or URL for it asks for nothing, so
                // there is nothing to answer.
                let config = database.options().embedding_config_for(schema);
                let Ok(request) = crate::search::embedding::prepared_embedding_request(
                    embedding, &chunk, &config,
                ) else {
                    continue;
                };
                let answer = serde_json::to_vec(&vector).map_err(|e| invalid(e.to_string()))?;
                known.insert(request, Arc::from(answer));
            }
        }
    }
    Ok(Arc::new(known))
}
