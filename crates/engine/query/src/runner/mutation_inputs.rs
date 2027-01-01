//! Input construction helpers for mutation operations.

use rapidhash::{HashMapExt, RapidHashMap};
use serde_json::Value as JsonValue;

use crate::document::{document_to_plan_doc, DocumentMapping};
use crate::error::{QueryError, Result};
use crate::mapper::{Field, Filter, Mutation, Requestable, Select};
use crate::plan::{AddInput, UpdateInput, UpsertInput};
use identity::Did;

use super::QueryRunner;

impl QueryRunner {
    /// Return the document IDs matching a filter, capped to `limit` results.
    pub async fn matching_doc_ids(
        &self,
        collection_name: &str,
        filter: Filter,
        limit: usize,
        show_deleted: bool,
    ) -> Result<Vec<String>> {
        self.selected_doc_ids(
            collection_name,
            None,
            filter,
            Some(limit),
            show_deleted,
            None,
            self.read_fetcher().as_ref(),
        )
        .await
    }

    /// The document IDs a full select of `doc_ids`, or of every document, with
    /// `filter` returns through `fetcher` for `caller_identity`, joins included.
    #[allow(clippy::too_many_arguments)]
    async fn selected_doc_ids(
        &self,
        collection_name: &str,
        doc_ids: Option<Vec<String>>,
        filter: Filter,
        limit: Option<usize>,
        show_deleted: bool,
        caller_identity: Option<Did>,
        fetcher: &dyn crate::fetcher::DocFetcher,
    ) -> Result<Vec<String>> {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add_render_key(0, "_docID");

        let mut select = Select::new(collection_name)
            .with_field(Field::new("_docID"))
            .with_filter(filter);
        if let Some(limit) = limit {
            select = select.with_limit(limit as u64);
        }
        select.doc_ids = doc_ids;
        select.document_mapping = mapping;
        select.show_deleted = show_deleted;

        let mut warnings = Vec::new();
        let mut refusals = Vec::new();
        let result = self
            .execute_select_internal(
                &select,
                fetcher,
                caller_identity,
                &mut warnings,
                &mut refusals,
            )
            .await?;
        let items = result.as_array().ok_or_else(|| {
            crate::error::QueryError::internal("filtered document selection returned a non-list")
        })?;

        items
            .iter()
            .map(|item| {
                item.get("_docID")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        crate::error::QueryError::internal(
                            "filtered document selection returned an invalid document ID",
                        )
                    })
            })
            .collect()
    }

    fn normalize_mutation_input_fields(
        &self,
        collection: &schema::CollectionVersion,
        input: &RapidHashMap<String, JsonValue>,
    ) -> Result<RapidHashMap<String, JsonValue>> {
        let mut normalized = RapidHashMap::with_capacity(input.len());

        for (field_name, value) in input {
            let name = input_field_name(collection, field_name);
            if collection
                .field_by_name(&name)
                .is_some_and(|field| field.relation_name.is_some() && !field.is_primary)
            {
                return Err(QueryError::SecondaryRelationInput(field_name.clone()));
            }
            normalized.insert(name, value.clone());
        }

        Ok(normalized)
    }

    /// Resolve a filter to document IDs by querying the collection.
    ///
    /// This is used for filter-based mutations where we need to first
    /// find matching documents, then perform the mutation on them. Named
    /// documents are narrowed to those the filter matches.
    pub(crate) async fn resolve_filter_to_doc_ids(
        &self,
        mutation: &Mutation,
        caller_identity: Option<Did>,
        fetcher: &dyn crate::fetcher::DocFetcher,
    ) -> Result<Option<Vec<String>>> {
        let Some(filter) = &mutation.filter else {
            return Ok(None);
        };
        let selects = filter.has_relation_filters() || filter.has_alias_filter();
        // An update checks a named document's own fields when it writes it; a
        // delete checks nothing once its documents are chosen.
        if mutation.doc_ids.is_some()
            && !selects
            && mutation.mutation_type != crate::mapper::MutationType::Delete
        {
            return Ok(None);
        }

        // A condition on a related document needs the join a select runs;
        // the stored document alone cannot satisfy it. The select reads as the
        // caller, so it sees only the related documents the caller may read.
        if selects || mutation.doc_ids.is_some() {
            // The write decides on every document these scans read, related
            // ones included, so a concurrent change to any of them aborts it.
            fetcher.set_scans_validated(true);
            let found = self
                .selected_doc_ids(
                    &mutation.collection_name,
                    mutation.doc_ids.clone(),
                    filter.clone(),
                    None,
                    false,
                    caller_identity,
                    fetcher,
                )
                .await;
            fetcher.set_scans_validated(false);
            return found.map(Some);
        }

        // Get the collection schema on-demand from provider
        let collection = self.get_collection(&mutation.collection_name).await?;

        let mapping = crate::document::filter_mapping(&collection, filter);

        // Read the candidates: through an index that answers the filter, or
        // else the whole collection. An update reads them for the parts its
        // filter and writes decide on, so the documents it then writes are
        // not validated over their other fields.
        let decided_on = if mutation.mutation_type == crate::mapper::MutationType::Update {
            let crdts = self
                .mutator
                .as_ref()
                .map(|mutator| mutator.crdts())
                .unwrap_or_default();
            let patch = mutation.update_fields(&collection)?;
            crate::update_parts::planned(&crdts, &collection, &patch, Some(filter))
        } else {
            None
        };
        // A condition on a function field decides on a value computed for the
        // document it reads. A policy-gated collection computes above its
        // permission filter, so such a filter resolves through the select
        // path (below) instead of here: the documents this scan hands back
        // carry stored fields only. Another collection computes at the read,
        // so the documents this scan decides on carry the fields it names.
        let names = crate::function_fields::FunctionFields::of_filter(Some(filter));
        let gated = collection.policy.is_some()
            && crate::plan::declared_function_fields(&collection, &names)
                .names()
                .next()
                .is_some();
        if gated {
            // The write decides on every document these scans read, related
            // ones included, so a concurrent change to any of them aborts it.
            fetcher.set_scans_validated(true);
            let found = self
                .selected_doc_ids(
                    &mutation.collection_name,
                    None,
                    filter.clone(),
                    None,
                    false,
                    caller_identity,
                    fetcher,
                )
                .await;
            fetcher.set_scans_validated(false);
            return found.map(Some);
        }
        let scoped = fetcher.computing(&names);
        let fetcher = scoped.as_deref().unwrap_or(fetcher);
        let (all_docs, undecided) = match self
            .index_filter_candidates(&collection, filter, decided_on.as_ref(), fetcher)
            .await?
        {
            Some(candidates) => (candidates.docs, candidates.undecided),
            None => {
                let docs = match &decided_on {
                    Some(fields) => {
                        fetcher
                            .get_all_projected(&mutation.collection_name, fields)
                            .await?
                    }
                    None => fetcher.get_all(&mutation.collection_name).await?,
                };
                (docs, false)
            }
        };

        // Apply filter to find matching documents
        let mut matching_ids = Vec::new();
        for doc in &all_docs {
            // Convert Document to fields array for filter matching
            let plan_doc = document_to_plan_doc(doc, &mapping)?;
            let fields = plan_doc.fields();

            if filter.matches(fields, &mapping)? {
                if let Some(id) = doc.id() {
                    matching_ids.push(id.to_string());
                }
            }
        }

        // ACP may later hide all matches and take the add branch. That does
        // not turn the raw filter result into a decision that none matched.
        if undecided
            && matching_ids.is_empty()
            && mutation.mutation_type == crate::mapper::MutationType::Upsert
        {
            self.decide_no_match(&collection, filter, &all_docs, fetcher)
                .await?;
        }

        Ok(Some(matching_ids))
    }

    /// Build document mapping for mutation result fields.
    pub(crate) fn build_mutation_mapping(
        &self,
        mutation: &Mutation,
        collection: &schema::CollectionVersion,
    ) -> Result<DocumentMapping> {
        let mut mapping = DocumentMapping::new();

        // Always reserve index 0 for _docID (matches Go DefraDB DocumentMapping pattern).
        // This ensures set_doc_id() at index 0 doesn't collide with requested field values.
        mapping.add(0, "_docID");

        // Add requested fields (starting at index 1+ since 0 is reserved for _docID)
        let mut has_docid_render = false;
        for requestable in &mutation.fields {
            match requestable {
                Requestable::Field(field) => {
                    if field.name == "_docID" {
                        // _docID is already at index 0, just add render key
                        mapping.add_render_key(0, field.output_name());
                        has_docid_render = true;
                        continue;
                    }
                    let index = mapping.next_index();
                    mapping.add_schema_field_named(collection, index, &field.name);
                    mapping.add_render_key(index, field.output_name());
                }
                Requestable::Blob(blob) => {
                    let index = mapping.next_index();
                    mapping.add_schema_field_named(collection, index, &blob.field.name);
                    if collection
                        .field_by_name(&blob.field.name)
                        .is_some_and(|field| field.kind.is_blob())
                    {
                        mapping.add_blob_render_key(
                            index,
                            blob.field.output_name(),
                            blob.read(&collection.name),
                        );
                    } else {
                        mapping.add_render_key(index, blob.field.output_name());
                    }
                }
                _ => {}
            }
        }

        // The filter is re-checked against the document the write decides on,
        // so its fields must be present, and a Blob among them marked, or the
        // whole stored object is compared instead of its identity.
        if let Some(ref filter) = mutation.filter {
            for field_name in filter.referenced_fields() {
                if mapping.first_index_of_name(&field_name).is_none() {
                    let index = mapping.next_index();
                    mapping.add(index, &field_name);
                }
                if collection
                    .field_by_name(&field_name)
                    .is_some_and(|field| field.kind.is_blob())
                {
                    mapping.add_blob_field(&field_name);
                }
            }
        }

        // When _version or relation sub-selects are requested, ensure _docID
        // is always rendered (needed to look up version/commit data and to
        // re-query relation data for each document after the mutation)
        let has_sub_select = mutation
            .fields
            .iter()
            .any(|r| matches!(r, Requestable::Select(_)));
        if has_sub_select && !has_docid_render {
            mapping.add_render_key(0, "_docID");
        }

        // If no fields explicitly requested, render _docID by default
        if mapping.render_keys.is_empty() {
            mapping.add_render_key(0, "_docID");
        }

        Ok(mapping)
    }

    /// Build AddInput objects from mutation input.
    pub(crate) fn build_create_inputs(
        &self,
        mutation: &Mutation,
        collection: &schema::CollectionVersion,
    ) -> Result<Vec<AddInput>> {
        let mut inputs = Vec::new();

        for doc_input in &mutation.create_input {
            let mut create_input = AddInput::new();
            let normalized = self.normalize_mutation_input_fields(collection, doc_input)?;
            for (field_name, value) in normalized {
                create_input = create_input.with_field(field_name.clone(), value.clone());
            }
            inputs.push(create_input);
        }

        Ok(inputs)
    }

    /// Build UpdateInput from mutation input.
    pub(crate) fn build_update_input(
        &self,
        mutation: &Mutation,
        collection: &schema::CollectionVersion,
    ) -> Result<UpdateInput> {
        let mut update_input = UpdateInput::new();

        let (fields, ops) = mutation.split_update(collection)?;
        let normalized = self.normalize_mutation_input_fields(collection, &fields)?;
        for (field_name, value) in &normalized {
            update_input = update_input.with_field(field_name.clone(), value.clone());
        }
        for (field_name, op) in ops {
            let field_name = input_field_name(collection, &field_name);
            if normalized.contains_key(&field_name) || update_input.ops.contains_key(&field_name) {
                return Err(crate::mapper::two_ops(&field_name));
            }
            update_input.ops.insert(field_name, op);
        }

        Ok(update_input)
    }

    /// Build UpsertInput from a field-value map.
    pub(crate) fn build_upsert_input_from_map(
        &self,
        collection: &schema::CollectionVersion,
        input: &RapidHashMap<String, JsonValue>,
    ) -> Result<UpsertInput> {
        let mut upsert_input = UpsertInput::new();

        let normalized = self.normalize_mutation_input_fields(collection, input)?;
        for (field_name, value) in &normalized {
            upsert_input = upsert_input.with_field(field_name.clone(), value.clone());
        }

        Ok(upsert_input)
    }
}

/// The field an input key writes: a one-sided relation's object field writes
/// its `_id` field.
fn input_field_name(collection: &schema::CollectionVersion, field_name: &str) -> String {
    collection
        .field_by_name(field_name)
        .filter(|field| field.kind.is_object() && !field.kind.is_array())
        .and_then(|field| {
            let fk_field_name = schema::CollectionVersion::relation_id_field_name(&field.name);
            collection
                .field_by_name(&fk_field_name)
                .map(|_| fk_field_name)
        })
        .unwrap_or_else(|| field_name.to_string())
}
