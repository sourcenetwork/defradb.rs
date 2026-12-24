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
    // A transform reads a vector in the shape any other read of it has.
    mapping.clear_scoring_only();
    for field in &collection.fields {
        if mapping.has_field(&field.name) {
            continue;
        }
        if field.function.is_none() && !field.kind.is_relation() {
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

/// Shared across native plans, local to the single WASM executor.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type AuthorizedFunctionFieldsHandle = Arc<AuthorizedFunctionFields>;

#[cfg(target_arch = "wasm32")]
pub(crate) type AuthorizedFunctionFieldsHandle = std::rc::Rc<AuthorizedFunctionFields>;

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
        let stored = stored_document(&self.collection, &self.mapping, doc)?;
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
}

/// Reconstruct stored inputs only, never relation results or rendered aliases.
fn stored_document(
    collection: &CollectionVersion,
    mapping: &DocumentMapping,
    doc: &Doc,
) -> Result<document::Document> {
    let mut stored = document::Document::new(collection.clone());
    for (name, indexes) in mapping.indexes_by_name_iter() {
        let Some(field) = collection.field_by_name(name) else {
            continue;
        };
        if field.function.is_some() || field.kind.is_relation() {
            continue;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use schema::{CType, FieldDescription, FieldKind};
    use serde_json::json;

    #[test]
    fn stored_input_excludes_rendered_columns_and_keeps_foreign_keys() {
        let collection = CollectionVersion::new(
            "Author",
            "v",
            "author",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
                FieldDescription::new("2", "_bookID", FieldKind::doc_id(), CType::LwwRegister),
                FieldDescription::new(
                    "3",
                    "books",
                    FieldKind::Relation {
                        collection_id: "book".into(),
                        is_array: true,
                    },
                    CType::LwwRegister,
                ),
                FieldDescription::new("4", "flag", FieldKind::string(), CType::LwwRegister)
                    .with_function("lens"),
            ],
        );
        let mut mapping = DocumentMapping::new();
        let mut doc = Doc::new(5);
        for (index, name, value) in [
            (0, "_docID", json!("author-cid")),
            (1, "_bookID", json!("book-cid")),
            (2, "books", json!([{"title":"rendered"}])),
            (3, "flag", json!("computed")),
            (4, "total", json!(99)),
        ] {
            mapping.add(index, name);
            doc.set(index, value);
        }
        let stored = stored_document(&collection, &mapping, &doc)
            .unwrap()
            .to_map()
            .unwrap();
        assert_eq!(stored.get("_bookID"), Some(&json!("book-cid")));
        for name in ["books", "flag", "total"] {
            assert!(!stored.contains_key(name), "{name}");
        }
    }
}
