//! Version and time-travel query execution
//!
//! Contains methods for executing queries against historical document versions:
//! - `execute_cid_query_with_version()` - Query by commit CID
//! - `execute_query_with_version()` - Query with version/time-travel support
//! - `resolve_relation_target_name()` - Resolve relation target collection names

use acp::{DocumentPermission, Identity};
use defra_core::doc_id::ParsedDocId;
use document::Document;
use identity::Did;
use rapidhash::{HashSetExt, RapidHashSet};
use schema::CollectionVersion;
use serde_json::Value as JsonValue;

use crate::document::project_blob_partial;
use crate::error::{QueryError, Result};
use crate::executor::GqlWarning;
use crate::fetcher::{AnchoredDocument, HistoricalAnchor};
use crate::mapper::{Requestable, Select};

use super::chunk_access::ChunkReads;
use super::plan;
use super::{DocFetcher, QueryRunner};

/// What a query with a `cid` argument is refused as on a `@dagless` collection.
pub(super) const AT_COMMIT: &str = "a read at a commit";

struct HistoricalRelations<'query> {
    fetcher: &'query dyn DocFetcher,
    anchor: HistoricalAnchor<'query>,
    caller: Option<&'query Did>,
    reader: Option<&'query Did>,
}

impl QueryRunner {
    ///
    /// Reconstructs the document as it existed at the specified commit CID
    /// by walking the merkle DAG backwards and replaying CRDT deltas.
    ///
    /// CID queries require `cid` argument and optionally `docID` for validation.
    /// For document CIDs, returns a single-element array. For collection CIDs
    /// (branchable collections), returns all documents visible at that state.
    ///
    /// ACP filtering is applied after document reconstruction: documents the
    /// caller lacks read permission for are excluded from results.
    pub(crate) async fn execute_cid_query_with_version(
        &self,
        select: &Select,
        fetcher: &dyn DocFetcher,
        caller_identity: Option<Did>,
        version_selection: Option<&Select>,
        refusals: &mut Vec<QueryError>,
    ) -> Result<JsonValue> {
        let cids = select.cid.as_ref().ok_or_else(|| {
            QueryError::internal("execute_cid_query called without CID - this is a bug")
        })?;
        if cids.is_empty() {
            return Err(QueryError::internal(
                "execute_cid_query called with empty CID array - this is a bug",
            ));
        }

        // Get expected docID from select.doc_ids (optional validation)
        let expected_doc_id = select.doc_ids.as_ref().and_then(|ids| ids.first());

        // Collection schema: scopes the fetch below, then builds the mapping.
        let collection = self.get_collection(&select.collection_name).await?;
        collection.require_history(AT_COMMIT)?;

        // Fetch document(s) at the specified CIDs.
        // For collection-level CIDs (branchable), this returns multiple documents.
        // For document-level CIDs, this returns a single document.
        let mut seen_cids = RapidHashSet::new();
        let mut documents = Vec::new();
        let mut chunk_reads = ChunkReads::default();
        // Read keys are fetched as the identity acting in the request.
        let reader = self
            .acting_identity(caller_identity.as_ref())
            .and_then(|value| Did::new(value).ok());
        for cid in cids {
            if !seen_cids.insert(cid.clone()) {
                continue;
            }

            match fetcher
                .get_documents_at_cid(
                    &collection,
                    cid,
                    expected_doc_id.map(|s| s.as_str()),
                    reader.as_ref(),
                )
                .await
            {
                Ok(docs) => {
                    documents.extend(docs.into_iter().map(|doc| (doc, cid.clone())));
                }
                Err(QueryError::HistoryPruned { doc_id, cid }) => {
                    let readable = match &collection.policy {
                        Some(policy) => {
                            let identity = Identity::from(caller_identity.clone());
                            match self
                                .check_doc_access_for_read(
                                    &identity,
                                    DocumentPermission::Read,
                                    &policy.id,
                                    &policy.resource_name,
                                    &doc_id,
                                )
                                .await
                            {
                                Ok(readable) => readable,
                                Err(error) => {
                                    let error = self.access_check_failure(error, |error| {
                                        QueryError::acp_check_failed(
                                            "read",
                                            &doc_id,
                                            error.to_string(),
                                        )
                                    });
                                    return Err(self
                                        .naming_given_doc_id(
                                            error,
                                            select.doc_ids.as_deref(),
                                            fetcher,
                                        )
                                        .await);
                                }
                            }
                        }
                        None => true,
                    };
                    if !readable {
                        tracing::debug!(
                            target: "acp::audit",
                            event = "cid_query_permission_denied",
                            doc_id = %doc_id,
                            "CID time-travel query: pruned history excluded by ACP"
                        );
                        continue;
                    }
                    // The application's read check hides the document here as
                    // it does a reconstructed one below, so the error naming
                    // the document reaches only a caller who may read it.
                    if !self
                        .app_or_chunk_readable(
                            &mut chunk_reads,
                            fetcher,
                            caller_identity.as_ref(),
                            &collection,
                            &doc_id,
                        )
                        .await?
                    {
                        continue;
                    }
                    return Err(QueryError::HistoryPruned { doc_id, cid });
                }
                Err(e) => {
                    let err_msg = e.to_string();
                    // docID mismatch: Go returns empty results
                    if err_msg.contains("cid either does not exist or belong to document") {
                        continue;
                    }
                    // Block not found in blockstore: propagate as error (Go does the same)
                    return Err(e);
                }
            }
        }

        // Apply ACP filtering: check read permission for each reconstructed document.
        // CID-based time-travel queries must enforce the same ACP rules as regular queries.
        // Documents the caller lacks read permission for are silently excluded (Go behavior).
        let app_identity = caller_identity.clone();
        let documents = if let Some(ref policy) = collection.policy {
            let identity = Identity::from(caller_identity);
            let mut permitted = Vec::with_capacity(documents.len());
            for (doc, cid) in documents {
                let doc_id = match doc.id() {
                    Some(id) => id.to_string(),
                    None => continue,
                };
                match self
                    .check_doc_access_for_read(
                        &identity,
                        DocumentPermission::Read,
                        &policy.id,
                        &policy.resource_name,
                        &doc_id,
                    )
                    .await
                {
                    Ok(true) => permitted.push((doc, cid)),
                    Ok(false) => {
                        tracing::debug!(
                            target: "acp::audit",
                            event = "cid_query_permission_denied",
                            doc_id = %doc_id,
                            identity = %identity,
                            "CID time-travel query: document excluded by ACP"
                        );
                    }
                    Err(e) => {
                        let error = self.access_check_failure(e, |e| {
                            QueryError::acp_check_failed("read", doc_id, e.to_string())
                        });
                        return Err(self
                            .naming_given_doc_id(error, select.doc_ids.as_deref(), fetcher)
                            .await);
                    }
                }
            }
            permitted
        } else {
            documents
        };
        let mut readable = Vec::with_capacity(documents.len());
        for (doc, cid) in documents {
            let doc_id = doc.id().map(|id| id.to_string()).unwrap_or_default();
            if self
                .app_or_chunk_readable(
                    &mut chunk_reads,
                    fetcher,
                    app_identity.as_ref(),
                    &collection,
                    &doc_id,
                )
                .await?
            {
                readable.push((doc, cid));
            }
        }
        let documents = readable;

        let documents = if let Some(ref filter) = select.filter {
            let mut filtered = Vec::with_capacity(documents.len());
            let inputs = crate::document::filter_mapping(&collection, filter);
            for (document, cid) in documents {
                let row = crate::document::document_to_plan_doc(&document, &inputs)?;
                if filter.matches(row.fields(), &inputs)? {
                    filtered.push((document, cid));
                }
            }
            filtered
        } else {
            documents
        };

        // Separate nested selects (relation fields) from scalar fields.
        // build_mapping can't handle nested selects, so we strip them and resolve relations separately.
        let mut nested_selects: Vec<&Select> = Vec::new();
        let scalar_fields: Vec<Requestable> = select
            .fields
            .iter()
            .filter(|f| {
                if let Requestable::Select(s) = f {
                    if s.field.name == "_version" {
                        return false;
                    }
                    nested_selects.push(s);
                    return false;
                }
                true
            })
            .cloned()
            .collect();

        let select_for_mapping = Select {
            fields: scalar_fields,
            ..select.clone()
        };

        // Build mapping for scalar fields only
        let mapping = plan::build_mapping(&select_for_mapping, &collection)?;

        // Process each document into a JSON object
        let mut result_array = crate::limits::ResultRows::new(self.context().result_memory_bytes());

        for (document, cid) in &documents {
            // Convert the document to JSON with only the requested scalar fields
            let mut obj = serde_json::Map::new();

            for render_key in &mapping.render_keys {
                let field_name = mapping
                    .try_find_name_from_index(render_key.index)
                    .unwrap_or("");

                let value = if field_name == "__typename" {
                    JsonValue::String(select.collection_name.clone())
                } else if field_name == "_docID" {
                    document
                        .id()
                        .map(|id| JsonValue::String(id.to_string()))
                        .unwrap_or(JsonValue::Null)
                } else if field_name == "_deleted" {
                    JsonValue::Bool(document.is_deleted())
                } else if let Some(nv) = document.get(field_name) {
                    crate::json_convert::normal_value_to_json(nv)?
                } else {
                    JsonValue::Null
                };
                let value = match &render_key.blob {
                    Some(read) => {
                        let (projected, refusal) = project_blob_partial(&value, read);
                        refusals.extend(refusal.map(QueryError::from));
                        projected
                    }
                    None => value,
                };

                obj.insert(render_key.key.clone(), value);
            }

            if let Some(id) = document.id().filter(|_| !nested_selects.is_empty()) {
                let doc_id = id.to_string();
                let relations = HistoricalRelations {
                    fetcher,
                    anchor: HistoricalAnchor {
                        cid,
                        doc_id: &doc_id,
                    },
                    caller: app_identity.as_ref(),
                    reader: reader.as_ref(),
                };
                for nested in &nested_selects {
                    let value = self
                        .render_historical_relation(
                            &relations,
                            &collection,
                            document,
                            nested,
                            refusals,
                        )
                        .await?;
                    obj.insert(nested.field.output_name().to_string(), value);
                }
            }

            // Add _version data if requested
            if let Some(version_select) = version_selection {
                let doc_id = document.id().map(|id| id.to_string());
                if let Some(doc_id_str) = doc_id {
                    let version_data = self
                        .fetch_version_data(
                            fetcher,
                            &doc_id_str,
                            version_select,
                            &collection.collection_id,
                            Some(cid.as_str()),
                        )
                        .await?;
                    let output_name = version_select.field.output_name();
                    obj.insert(output_name.to_string(), version_data);
                }
            }

            let mut row = JsonValue::Object(obj);
            crate::document::fill(&mut row, fetcher, refusals).await;
            result_array.push(row)?;
        }

        Ok(JsonValue::Array(result_array.into_rows()))
    }

    /// Execute a regular query with _version field support.
    ///
    /// This handles queries that include _version selection but don't have a CID argument.
    /// For each document result, fetches the commit history and adds _version data.
    pub(crate) async fn execute_query_with_version(
        &self,
        select: &Select,
        fetcher: &dyn DocFetcher,
        caller_identity: Option<Did>,
        version_selection: Option<&Select>,
        warnings: &mut Vec<GqlWarning>,
        refusals: &mut Vec<QueryError>,
    ) -> Result<JsonValue> {
        // Get collection schema
        let collection = self.get_collection(&select.collection_name).await?;

        // Check if _docID is already in the selection (we need it to fetch version data)
        let has_doc_id = select.fields.iter().any(|f| {
            if let Requestable::Field(field) = f {
                field.name == "_docID"
            } else {
                false
            }
        });

        // Build a modified select without _version for the regular query
        // (We'll add _version data after fetching documents)
        // Also add _docID if not already present (needed to fetch version data)
        let mut fields_without_version: Vec<Requestable> = select
            .fields
            .iter()
            .filter(|f| {
                if let Requestable::Select(s) = f {
                    s.field.name != "_version"
                } else {
                    true
                }
            })
            .cloned()
            .collect();

        // Add _docID field if not already present
        if !has_doc_id {
            fields_without_version.push(Requestable::Field(crate::mapper::Field {
                name: "_docID".to_string(),
                alias: None,
            }));
        }

        let select_without_version = Select {
            fields: fields_without_version,
            ..select.clone()
        };

        // Check if remaining fields need the Planner (has real nested selections)
        let has_nested = select_without_version
            .fields
            .iter()
            .any(|f| matches!(f, Requestable::Select(_)));

        let filter_has_relations = select
            .filter
            .as_ref()
            .map(|f| f.has_relation_filters())
            .unwrap_or(false);

        let order_has_relations = select
            .order_by
            .as_ref()
            .map(|o| o.has_relation_order())
            .unwrap_or(false);

        // Views always need the planner (they execute queries, not storage reads)
        let is_view = collection.query.is_some();

        // Execute the query for document data (without _version)
        let result = if is_view
            || has_nested
            || filter_has_relations
            || order_has_relations
            || collection.chunk_of.is_some()
        {
            self.execute_nested_select_with_planner(
                &select_without_version,
                fetcher,
                caller_identity,
                warnings,
                refusals,
            )
            .await?
        } else {
            self.execute_simple_select(
                &select_without_version,
                fetcher,
                &collection,
                caller_identity,
                refusals,
            )
            .await?
        };

        // If no _version selection, return as-is
        let version_select = match version_selection {
            Some(v) => v,
            None => return Ok(result),
        };

        // Add _version data to each document result
        let results = result
            .as_array()
            .ok_or_else(|| QueryError::internal("Expected array result"))?;

        let mut enriched_results = Vec::new();
        for doc_json in results {
            let mut doc_obj = doc_json
                .as_object()
                .ok_or_else(|| QueryError::internal("Expected object in result"))?
                .clone();

            // Get document ID from the result
            let doc_id = doc_obj
                .get("_docID")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());

            // Remove _docID if it wasn't originally requested
            if !has_doc_id {
                doc_obj.remove("_docID");
            }

            if let Some(doc_id_str) = doc_id {
                let version_data = self
                    .fetch_version_data(
                        fetcher,
                        &doc_id_str,
                        version_select,
                        &collection.collection_id,
                        None,
                    )
                    .await?;
                let output_name = version_select.field.output_name();
                doc_obj.insert(output_name.to_string(), version_data);
            } else {
                // No docID available - return empty version array
                let output_name = version_select.field.output_name();
                doc_obj.insert(output_name.to_string(), JsonValue::Array(vec![]));
            }

            enriched_results.push(JsonValue::Object(doc_obj));
        }

        Ok(JsonValue::Array(enriched_results))
    }

    async fn render_historical_relation(
        &self,
        relations: &HistoricalRelations<'_>,
        parent: &CollectionVersion,
        document: &Document,
        select: &Select,
        refusals: &mut Vec<QueryError>,
    ) -> Result<JsonValue> {
        let relation_name = &select.field.name;
        let fk = CollectionVersion::relation_id_field_name(relation_name);
        let Some(id) = related_doc_id(document, &fk)? else {
            return Ok(JsonValue::Null);
        };
        let Some(target_name) = self
            .resolve_relation_target_name(parent, relation_name)
            .await
        else {
            return Ok(JsonValue::Null);
        };
        let collection = self.get_collection(&target_name).await?;
        // A value stored before a document migration is an alias.
        let id = self
            .decided_doc_id(id.into(), &collection, relations.caller, relations.fetcher)
            .await?
            .into_owned();
        let identity = Identity::from(relations.caller.cloned());
        if let Some(policy) = &collection.policy {
            let allowed = match self
                .check_doc_access_for_read(
                    &identity,
                    DocumentPermission::Read,
                    &policy.id,
                    &policy.resource_name,
                    &id,
                )
                .await
            {
                Ok(allowed) => allowed,
                Err(error) => {
                    let error = self.access_check_failure(error, |error| {
                        QueryError::acp_check_failed("read", &id, error.to_string())
                    });
                    // The caller is answered with the stored DocID, which `id`
                    // no longer is when that one is an alias.
                    let given = related_doc_id(document, &fk)?;
                    return Err(self
                        .naming_given_doc_id(error, Some(given.as_slice()), relations.fetcher)
                        .await);
                }
            };
            if !allowed {
                return Ok(JsonValue::Null);
            }
        }
        let allowed = if collection.chunk_of.is_some() {
            self.chunk_readable(
                &mut super::chunk_access::ChunkReads::default(),
                relations.fetcher,
                &identity,
                relations.caller,
                &collection,
                &id,
            )
            .await?
        } else {
            self.app_may_read(relations.caller, &collection, &id)
                .await?
        };
        if !allowed {
            return Ok(JsonValue::Null);
        }
        let anchored = if collection.is_dagless {
            AnchoredDocument::Unrecorded
        } else {
            relations
                .fetcher
                .get_document_at_anchor(&collection, &id, relations.anchor, relations.reader)
                .await?
        };
        let related = match anchored {
            AnchoredDocument::At(related) => *related,
            AnchoredDocument::Absent => return Ok(JsonValue::Null),
            // A parent version with no recorded cutoff, or a dagless document,
            // which keeps no other state, is read as it is now.
            AnchoredDocument::Unrecorded => {
                let result = relations
                    .fetcher
                    .get_by_ids(&collection.name, std::slice::from_ref(&id))
                    .await?;
                match result.into_docs().into_iter().next() {
                    Some(related) => related,
                    None => return Ok(JsonValue::Null),
                }
            }
        };
        let mut object =
            self.render_document_fields(&related, select, &collection.name, refusals)?;
        for field in &select.fields {
            if let Requestable::Select(nested) = field {
                if nested.field.name == "_version" {
                    continue;
                }
                let value = Box::pin(self.render_historical_relation(
                    relations,
                    &collection,
                    &related,
                    nested,
                    refusals,
                ))
                .await?;
                object.insert(nested.field.output_name().to_string(), value);
            }
        }
        Ok(JsonValue::Object(object))
    }

    /// Resolve the actual collection name for a relation field on a parent collection.
    ///
    /// Nested selects have collection_name set to the field name (e.g., "author"),
    /// but fetcher operations need the collection type name (e.g., "Author").
    /// This method resolves the target collection name by looking at the parent
    /// collection's relation field metadata.
    async fn resolve_relation_target_name(
        &self,
        parent_collection: &CollectionVersion,
        relation_field_name: &str,
    ) -> Option<String> {
        let field = parent_collection.field_by_name(relation_field_name)?;
        let target_id = field.kind.relation_collection_id()?;

        let provider = self.effective_provider();

        // For Named fields, target_id is the collection name directly
        if let Ok(Some(coll)) = provider.get_collection(target_id).await {
            return Some(coll.name.clone());
        }

        // For Relation fields, target_id is a collection_id/version_id — search by ID
        if let Ok(names) = provider.list_collections().await {
            for name in names {
                if let Ok(Some(coll)) = provider.get_collection(&name).await {
                    if coll.collection_id == target_id || coll.version_id == target_id {
                        return Some(coll.name.clone());
                    }
                }
            }
        }
        None
    }
}

/// The DocID the relation field `fk` of `document` stores, in its canonical
/// spelling: the access checks and the read of the related document name one
/// document, however the stored value wrote its DocID.
fn related_doc_id(document: &Document, fk: &str) -> Result<Option<String>> {
    let Some(JsonValue::String(mut id)) = document
        .get(fk)
        .map(crate::json_convert::normal_value_to_json)
        .transpose()?
    else {
        return Ok(None);
    };
    ParsedDocId::canonicalize(&mut id);
    Ok(Some(id))
}
