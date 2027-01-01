//! View cache serialization utilities for materialized views.
//!
//! Materialized views store query results in a cache. These utilities handle
//! serializing and deserializing view items (Docs) to/from the cache format.

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::fetcher::ViewCacheRow;
use crate::planner::Doc;
use serde_json::Value as JsonValue;
use std::borrow::Cow;

/// Serialize a Doc for view cache storage.
///
/// The format is a JSON array of field values in mapping order.
/// This matches Go's ViewCacheItem serialization format.
pub fn marshal_view_item(doc: &Doc, mapping: &DocumentMapping) -> Result<Vec<u8>> {
    let rendered = mapping.render_doc_to_json_raw(doc);
    serde_json::to_vec(&rendered)
        .map_err(|e| QueryError::internal(format!("failed to serialize view cache item: {}", e)))
}

/// Turn a stored row back into a Doc.
///
/// Expects a JSON object with field values keyed by field name.
/// Reconstructs a Doc with values at the correct mapping indexes.
pub fn unmarshal_view_item(row: ViewCacheRow, mapping: &DocumentMapping) -> Result<Doc> {
    let json = row.into_json()?;

    let obj = json
        .as_object()
        .ok_or_else(|| QueryError::internal("view cache item is not a JSON object"))?;

    let mut doc = Doc::new(mapping.next_index());

    // Restore every mapped field by its name, including fields the query uses
    // only for filtering or ordering and never renders.
    for (name, indexes) in mapping.indexes_by_name_iter() {
        if let Some(value) = obj.get(name) {
            // A filter compares a Blob by its hash and size, which an older row lacks.
            let value = match value {
                JsonValue::String(text) if mapping.is_blob_field(name) => {
                    Cow::Owned(document::encoding::blob_text_to_json(text))
                }
                value => Cow::Borrowed(value),
            };
            for &index in indexes {
                doc.set(index, value.as_ref().clone());
            }
        }
    }

    // Restore values at correct indexes using render key names when the row
    // did not carry the underlying field name.
    for rk in &mapping.render_keys {
        if doc.get(rk.index).is_none() {
            if let Some(value) = obj.get(&rk.key) {
                doc.set(rk.index, value.clone());
            }
        }
    }

    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stored(bytes: &'static [u8]) -> ViewCacheRow {
        ViewCacheRow::Bytes(bytes::Bytes::from_static(bytes))
    }

    #[test]
    fn a_row_reads_the_same_as_bytes_and_as_json() {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "name");
        mapping.add(1, "score");
        mapping.add_render_key(0, "alias");
        mapping.add_render_key(1, "score");
        let row = json!({"name": "Alice", "score": 0.1, "nested": {"list": [1, -2, null]}});
        let bytes = serde_json::to_vec(&row).unwrap();

        let from_bytes = unmarshal_view_item(ViewCacheRow::Bytes(bytes.into()), &mapping).unwrap();
        let from_json = unmarshal_view_item(ViewCacheRow::Json(row), &mapping).unwrap();

        assert_eq!(
            mapping.render_doc_to_json(&from_bytes),
            mapping.render_doc_to_json(&from_json)
        );
        assert_eq!(from_json.get(1), Some(&json!(0.1)));
    }

    #[test]
    fn test_marshal_unmarshal_roundtrip() {
        // Create a mapping with some fields
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping.add(2, "age");
        mapping.add_render_key(0, "_docID");
        mapping.add_render_key(1, "name");
        mapping.add_render_key(2, "age");

        // Create a doc with values
        let mut doc = Doc::new(3);
        doc.set(0, json!("bae-123"));
        doc.set(1, json!("Alice"));
        doc.set(2, json!(30));

        // Marshal
        let bytes = marshal_view_item(&doc, &mapping).unwrap();

        // Unmarshal
        let restored = unmarshal_view_item(ViewCacheRow::Bytes(bytes.into()), &mapping).unwrap();

        // Verify
        assert_eq!(restored.get(0), Some(&json!("bae-123")));
        assert_eq!(restored.get(1), Some(&json!("Alice")));
        assert_eq!(restored.get(2), Some(&json!(30)));
    }

    #[test]
    fn test_unmarshal_handles_null_fields() {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping.add_render_key(0, "_docID");
        mapping.add_render_key(1, "name");

        let json_bytes = br#"{"_docID":"bae-456","name":null}"#;
        let doc = unmarshal_view_item(stored(json_bytes), &mapping).unwrap();

        assert_eq!(doc.get(0), Some(&json!("bae-456")));
        assert_eq!(doc.get(1), Some(&json!(null)));
    }

    #[test]
    fn test_unmarshal_restores_order_only_field_without_rendering_it() {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping.add(2, "score");
        mapping.add_render_key(1, "name");

        let doc = unmarshal_view_item(stored(br#"{"name":"Alice","score":7}"#), &mapping).unwrap();

        assert_eq!(doc.get(1), Some(&json!("Alice")));
        assert_eq!(doc.get(2), Some(&json!(7)));
        assert_eq!(mapping.render_doc_to_json(&doc), json!({"name": "Alice"}));
    }

    #[test]
    fn test_unmarshal_restores_aliased_selection() {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping.add_render_key(1, "userName");

        let doc = unmarshal_view_item(stored(br#"{"name":"Alice"}"#), &mapping).unwrap();

        assert_eq!(doc.get(1), Some(&json!("Alice")));
        assert_eq!(
            mapping.render_doc_to_json(&doc),
            json!({"userName": "Alice"})
        );
    }
}
