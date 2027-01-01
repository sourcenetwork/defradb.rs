//! The plan row a write mutation answers with.

use document::Document;
use serde_json::Value as JsonValue;

use super::create_conversions;
use crate::document::{DocumentMapping, DELETED_FIELD_NAME};
use crate::error::Result;
use crate::planner::Doc;

/// Build the plan `Doc` a mutation answers with from the document it wrote.
pub(super) fn answer_doc(
    document: &Document,
    doc_id: Option<String>,
    mapping: &DocumentMapping,
) -> Result<Doc> {
    let mut doc = Doc::new(mapping.next_index());

    if let Some(doc_id) = doc_id {
        doc.set_doc_id(doc_id.clone());
        for &index in mapping.indexes_of_name("_docID").unwrap_or_default() {
            doc.set(index, JsonValue::String(doc_id.clone()));
        }
    }

    for &index in mapping
        .indexes_of_name(DELETED_FIELD_NAME)
        .unwrap_or_default()
    {
        doc.set(index, JsonValue::Bool(false));
    }

    for (name, value) in document.values() {
        for &index in mapping.indexes_of_name(name).unwrap_or_default() {
            // A stored write must not fail over a float JSON cannot hold.
            doc.set(
                index,
                create_conversions::normal_value_to_json(value.value())?,
            );
        }
    }

    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use schema::{CType, CollectionBuilder, FieldDescription, FieldKind, ScalarKind};
    use serde_json::json;

    fn collection() -> schema::CollectionVersion {
        CollectionBuilder::new("User", "bafytest")
            .field(FieldDescription::new(
                "1",
                "name",
                FieldKind::Scalar(ScalarKind::NillableString),
                CType::LwwRegister,
            ))
            .build()
    }

    #[test]
    fn infinite_float64_answers_null() {
        let mut document = Document::new(collection());
        document
            .set("name", document::NormalValue::Float64(f64::INFINITY))
            .unwrap();
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");

        let doc = answer_doc(&document, Some("bae-doc".to_string()), &mapping).unwrap();

        assert_eq!(doc.get(1), Some(&json!(null)));
    }

    #[test]
    fn aliases_deleted_and_fields_are_filled() {
        let mut document = Document::new(collection());
        document
            .set("name", document::NormalValue::String("Ada".to_string()))
            .unwrap();
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "_docID");
        mapping.add(2, DELETED_FIELD_NAME);
        mapping.add(3, "name");
        mapping.add(4, "name");

        let doc = answer_doc(&document, Some("bae-doc".to_string()), &mapping).unwrap();

        assert_eq!(doc.get(0), Some(&json!("bae-doc")));
        assert_eq!(doc.get(1), Some(&json!("bae-doc")));
        assert_eq!(doc.get(2), Some(&json!(false)));
        assert_eq!(doc.get(3), Some(&json!("Ada")));
        assert_eq!(doc.get(4), Some(&json!("Ada")));
    }
}
