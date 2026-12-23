//! Document conversion utilities

use document::Document;
use serde_json::Value as JsonValue;

use crate::doc::{Doc, DocStatus};
use crate::error::Result;
use crate::json_convert::{
    float32_array_exact_to_json, nillable_float32_element_array_exact_to_json, normal_value_to_json,
};

use base64::Engine;

use crate::document::mapping::{blob_read_span, SPANS_KEY};
use crate::document::DocumentMapping;
use crate::error::QueryError;
use crate::fetcher::DocFetcher;

/// The reserved field name for document deletion status.
pub const DELETED_FIELD_NAME: &str = "_deleted";

/// Convert a storage `Document` to a plan `Doc` using the given mapping.
///
/// This function maps fields from the storage document to the positions
/// defined in the `DocumentMapping`, producing a `Doc` that can be used
/// in query plan execution.
///
/// # Arguments
///
/// * `doc` - The storage document to convert
/// * `mapping` - The document mapping defining field positions
///
/// # Returns
///
/// A `Doc` with fields positioned according to the mapping, or an error
/// if value conversion fails.
pub fn document_to_plan_doc(doc: &Document, mapping: &DocumentMapping) -> Result<Doc> {
    document_to_plan_doc_with_status(doc, mapping, false)
}

/// Convert a storage `Document` to a plan `Doc` with deletion status.
///
/// This function maps fields from the storage document to the positions
/// defined in the `DocumentMapping`, and sets the deletion status on the
/// resulting `Doc`.
///
/// # Arguments
///
/// * `doc` - The storage document to convert
/// * `mapping` - The document mapping defining field positions
/// * `is_deleted` - Whether the document is marked as deleted
///
/// # Returns
///
/// A `Doc` with fields positioned according to the mapping and deletion
/// status set, or an error if value conversion fails.
pub fn document_to_plan_doc_with_status(
    doc: &Document,
    mapping: &DocumentMapping,
    is_deleted: bool,
) -> Result<Doc> {
    let num_fields = mapping.next_index();
    let mut fields: Vec<Option<JsonValue>> = vec![None; num_fields];

    // Set _docID if present in mapping
    if let Some(index) = mapping.first_index_of_name("_docID") {
        if let Some(doc_id) = doc.id() {
            fields[index] = Some(JsonValue::String(doc_id.to_string()));
        }
    }
    if let Some(doc_id) = doc.id() {
        let missing_at_zero = mapping
            .first_index_of_name("_docID")
            .is_none_or(|index| index != 0);
        if missing_at_zero && num_fields > 0 {
            fields[0] = Some(JsonValue::String(doc_id.to_string()));
        }
    }

    // Set _deleted if present in mapping
    if let Some(index) = mapping.first_index_of_name(DELETED_FIELD_NAME) {
        fields[index] = Some(JsonValue::Bool(is_deleted));
    }

    // Set other fields from the document.
    // Count ALL stored fields (matching Go's KV-pair counting), not just those in the
    // mapping: the ones a projected read left undecoded count as well.
    let stored_field_count = doc.field_names().count() + doc.unread_fields();
    let mut unrenderable_json = false;
    for field_name in doc.field_names() {
        if let Some(value) = doc.get(field_name) {
            // An aliased repeat selects the field again at its own index.
            for &index in mapping.indexes_of_name(field_name).unwrap_or(&[]) {
                if mapping.defer_json_errors
                    && matches!(value, document::NormalValue::UnrenderableJson(_))
                {
                    unrenderable_json = true;
                    continue;
                }
                let json = match value {
                    // The shortest-decimal widening exists for rendering. A
                    // vector only a similarity search reads takes its stored values.
                    document::NormalValue::Float32Array(arr) if mapping.is_scoring_only(index) => {
                        float32_array_exact_to_json(arr)?
                    }
                    document::NormalValue::NillableFloat32ElementArray(arr)
                        if mapping.is_scoring_only(index) =>
                    {
                        nillable_float32_element_array_exact_to_json(arr)?
                    }
                    _ => normal_value_to_json(value)?,
                };
                fields[index] = Some(json);
            }
        }
    }

    let mut plan_doc = Doc::with_fields(fields);
    plan_doc.stored_field_count = stored_field_count;
    plan_doc.unrenderable_json = unrenderable_json;
    if is_deleted {
        plan_doc.status = DocStatus::Deleted;
    }
    Ok(plan_doc)
}

/// Fill in the `bytes` a selected Blob read asks of a value held in pieces.
///
/// A read that the cap or the range refuses is left for projection to refuse,
/// so no piece is read for it.
pub(crate) async fn resolve_blob_pieces(
    doc: &mut Doc,
    mapping: &DocumentMapping,
    fetcher: &dyn DocFetcher,
) -> Result<()> {
    for render_key in &mapping.render_keys {
        let Some(read) = &render_key.blob else {
            continue;
        };
        if read.bytes.is_none() {
            continue;
        }
        let Some(JsonValue::Object(field)) = doc.get(render_key.index).cloned() else {
            continue;
        };
        if field.contains_key("bytes") {
            continue;
        }
        let Some(size) = field.get("size").and_then(JsonValue::as_u64) else {
            continue;
        };
        let Ok(Some((start, end))) = blob_read_span(size, read) else {
            continue;
        };
        let Some(pieces) = field
            .get("pieces")
            .and_then(JsonValue::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        let mut resolved = field;
        let mut spans = resolved
            .get(SPANS_KEY)
            .and_then(JsonValue::as_object)
            .cloned()
            .unwrap_or_default();
        let span_key = format!("{}-{}", start, end);
        if !spans.contains_key(&span_key) {
            let refused = |source: storage::Error| QueryError::BlobPieceRead {
                field: read.label.clone(),
                source,
            };
            let cid: cid::Cid = pieces
                .parse()
                .map_err(|error: cid::Error| refused(storage::Error::from(error)))?;
            let root = defra_core::ListRoot::from_cid(&cid).map_err(|_| {
                refused(storage::stores::piece_store::PieceStore::not_list_error(
                    &cid,
                ))
            })?;
            let bytes = fetcher
                .blob_bytes(root, start, end - start)
                .await
                .map_err(refused)?;
            spans.insert(
                span_key,
                JsonValue::String(base64::engine::general_purpose::STANDARD.encode(&bytes)),
            );
        }
        resolved.insert(SPANS_KEY.to_string(), JsonValue::Object(spans));
        doc.set(render_key.index, JsonValue::Object(resolved));
    }
    Ok(())
}

/// Convert a slice of storage `Document`s to plan `Doc`s using the given mapping.
///
/// # Arguments
///
/// * `docs` - The storage documents to convert
/// * `mapping` - The document mapping defining field positions
///
/// # Returns
///
/// A vector of `Doc`s, or an error if any value conversion fails.
pub fn documents_to_plan_docs(docs: &[Document], mapping: &DocumentMapping) -> Result<Vec<Doc>> {
    let mut result = Vec::with_capacity(docs.len());
    for doc in docs {
        result.push(document_to_plan_doc(doc, mapping)?);
    }
    Ok(result)
}

/// Convert a slice of storage `Document`s with deletion status to plan `Doc`s.
///
/// # Arguments
///
/// * `docs` - The storage documents with their deletion status (document, is_deleted)
/// * `mapping` - The document mapping defining field positions
///
/// # Returns
///
/// A vector of `Doc`s with deletion status set, or an error if any value conversion fails.
pub fn documents_with_status_to_plan_docs(
    docs: &[(Document, bool)],
    mapping: &DocumentMapping,
) -> Result<Vec<Doc>> {
    let mut result = Vec::with_capacity(docs.len());
    for (doc, is_deleted) in docs {
        result.push(document_to_plan_doc_with_status(doc, mapping, *is_deleted)?);
    }
    Ok(result)
}

/// A predicate needs only its own inputs, even when the row contains a
/// field that cannot be expanded. Keep their original schema positions.
pub(crate) fn filter_mapping(
    collection: &schema::CollectionVersion,
    filter: &crate::mapper::Filter,
) -> DocumentMapping {
    let fields = filter.referenced_fields();
    let mut mapping = DocumentMapping::new();
    for (index, field) in collection.fields.iter().enumerate() {
        if field.name == "_docID" || fields.contains(&field.name) {
            mapping.add_schema_field(index, field);
        }
    }
    mapping
}

/// Evaluate a mutation predicate against its input fields.
pub(crate) fn matches_document_filter(
    doc: &Document,
    collection: &schema::CollectionVersion,
    filter: &crate::mapper::Filter,
) -> Result<bool> {
    let Some(filter) = filter.local_part() else {
        return Ok(true);
    };
    let mapping = filter_mapping(collection, &filter);
    let doc = document_to_plan_doc(doc, &mapping)?;
    filter.matches(doc.fields(), &mapping)
}

#[cfg(test)]
mod tests {
    use super::*;
    use schema::{CType, CollectionBuilder, FieldDescription, FieldKind};

    fn chunk(value: document::NormalValue, kind: FieldKind) -> Document {
        let collection = CollectionBuilder::new("Article__body_chunk", "bafytest")
            .field(FieldDescription::new(
                "1",
                "body_v",
                kind,
                CType::LwwRegister,
            ))
            .build();
        let mut chunk = Document::new(collection);
        chunk.set("body_v", value).unwrap();
        chunk
    }

    #[test]
    fn scoring_only_float32_arrays_convert_exact_values() {
        let chunk = chunk(
            document::NormalValue::Float32Array(vec![0.1, 0.0, 0.0]),
            FieldKind::float32_array(),
        );
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "body_v");

        assert_eq!(
            document_to_plan_doc(&chunk, &mapping).unwrap().get(0),
            Some(&JsonValue::Array(vec![
                serde_json::json!(0.1),
                serde_json::json!(0),
                serde_json::json!(0),
            ]))
        );
        mapping.mark_scoring_only(0);
        assert_eq!(
            document_to_plan_doc(&chunk, &mapping).unwrap().get(0),
            Some(&JsonValue::Array(vec![
                serde_json::json!(0.100_000_001_490_116_12),
                serde_json::json!(0),
                serde_json::json!(0),
            ]))
        );
    }

    #[test]
    fn scoring_only_nillable_float32_arrays_convert_exact_values() {
        let chunk = chunk(
            document::NormalValue::NillableFloat32ElementArray(vec![None, Some(0.1), Some(0.0)]),
            FieldKind::nillable_float32_array(),
        );
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "body_v");

        assert_eq!(
            document_to_plan_doc(&chunk, &mapping).unwrap().get(0),
            Some(&JsonValue::Array(vec![
                JsonValue::Null,
                serde_json::json!(0.1),
                serde_json::json!(0),
            ]))
        );
        mapping.mark_scoring_only(0);
        assert_eq!(
            document_to_plan_doc(&chunk, &mapping).unwrap().get(0),
            Some(&JsonValue::Array(vec![
                JsonValue::Null,
                serde_json::json!(0.100_000_001_490_116_12),
                serde_json::json!(0),
            ]))
        );
    }
}
