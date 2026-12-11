//! Function fields computed once the caller may read the document.
//!
//! A scan reads every stored document, and the permission filter drops the
//! ones the caller may not read. A function field is computed from a stored
//! document, so computing it at the scan transforms documents the caller is
//! then denied: a transform with an observable effect runs for them, and a
//! condition on the field decides on a value the caller may not see. For a
//! `@policy` collection the computation therefore happens in the permission
//! filter itself, on the documents it admits, which is the one place every
//! read path passes through after authorization. The conditions that read a
//! function field then run above it.

use std::sync::Arc;

use document::encoding::json_to_normal_value;
use schema::CollectionVersion;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::fetcher::DocFetcher;
use crate::function_fields::FunctionFields;
use crate::mapper::Filter;
use crate::planner::Doc;

/// The function fields of `collection` that `requested` computes: the fields
/// the collection declares as functions, and not a relation or an alias that
/// happens to share a name with one of another collection.
pub(crate) fn declared_function_fields(
    collection: &CollectionVersion,
    requested: &FunctionFields,
) -> FunctionFields {
    let declared: rapidhash::RapidHashSet<&str> = collection
        .fields
        .iter()
        .filter(|field| field.function.is_some())
        .map(|field| field.name.as_str())
        .collect();
    FunctionFields::named(requested.names().filter(|name| declared.contains(name)))
}

/// Give `mapping` an index for every stored field of `collection`, with no
/// render key: a transform reads the whole stored document, so the scan must
/// carry the fields the request does not select, and a field without a render
/// key never reaches the response. The fields `deferred` names but nothing
/// selected get a column too: a condition on a function field decides on a
/// value computed into this row, so the field it names needs one.
pub(crate) fn extend_mapping(
    mapping: &mut DocumentMapping,
    collection: &CollectionVersion,
    deferred: Option<&Filter>,
) {
    for field in &collection.fields {
        if mapping.has_field(&field.name) {
            continue;
        }
        if field.function.is_none() {
            let index = mapping.next_index();
            mapping.add(index, field.name.clone());
        }
    }
    for name in deferred.map(Filter::referenced_fields).unwrap_or_default() {
        if mapping.has_field(&name) || collection.field_by_name(&name).is_none() {
            continue;
        }
        let index = mapping.next_index();
        mapping.add(index, name);
    }
}

/// The function fields a read computes for the documents a permission check
/// admitted, and where the row put the stored fields their transforms read.
pub(crate) struct AuthorizedFunctionFields {
    fetcher: Arc<dyn DocFetcher>,
    function_fields: FunctionFields,
    collection: CollectionVersion,
    mapping: DocumentMapping,
}

impl AuthorizedFunctionFields {
    /// Computing `function_fields` above rows whose mapping carries every
    /// stored field of `collection`, so a transform reads the document the row
    /// holds, never one read again from another snapshot.
    pub(crate) fn new(
        fetcher: Arc<dyn DocFetcher>,
        function_fields: FunctionFields,
        collection: CollectionVersion,
        mapping: DocumentMapping,
    ) -> Self {
        Self {
            fetcher,
            function_fields,
            collection,
            mapping,
        }
    }

    /// `doc` with the computed function fields of the request filled in. The
    /// transform reads the whole stored document, which the row carries: the
    /// plan extends its mapping so a scan fills every stored field.
    pub(crate) async fn computed(&self, doc: &Doc) -> Result<Doc> {
        let stored = self.stored(doc)?;
        let computed = self
            .fetcher
            .compute_function_fields(&self.collection.name, stored)
            .await?;
        let mut merged = doc.deep_clone();
        for (name, indexes) in self.mapping.indexes_by_name_iter() {
            if !self.function_fields.computes(name) {
                continue;
            }
            let Some(value) = computed.get(name) else {
                continue;
            };
            // A value the document cannot carry as JSON — an infinity a
            // `Float32` field cannot hold, say — fails the request instead of
            // answering null: the transform produced it for a document the
            // caller may read, so the answer is the error, not a null field.
            let value = crate::json_convert::normal_value_to_json(value)?;
            for index in indexes {
                merged.set(*index, value.clone());
            }
        }
        Ok(merged)
    }

    /// The stored document a plan row carries, through the mapping its scan
    /// filled. A value the row cannot hand back as a stored value fails the
    /// request: the transform would otherwise read a document with a field
    /// missing.
    fn stored(&self, doc: &Doc) -> Result<document::Document> {
        let mut stored = document::Document::new(self.collection.clone());
        for (name, indexes) in self.mapping.indexes_by_name_iter() {
            let Some(index) = indexes.first() else {
                continue;
            };
            let Some(value) = doc.get(*index) else {
                continue;
            };
            let value = json_to_normal_value(value.clone()).map_err(|error| {
                QueryError::execution(format!(
                    "stored field {name} is not a document value: {error}"
                ))
            })?;
            stored.load(name.to_owned(), value);
        }
        Ok(stored)
    }
}
