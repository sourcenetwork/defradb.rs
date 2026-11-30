//! Computed fields backed by registered Lens transforms.

use std::sync::Arc;

use document::Document;
use lens::{TransformId, TransformStore};
use query::error::QueryError;
use rapidhash::{HashSetExt, RapidHashSet};

use crate::collection::Collection;
use crate::definition::migration::helpers::json_to_native_value;

/// Apply every `@function` field in `collection` to `doc` without changing
/// stored state.
pub(crate) async fn apply_function_fields(
    mut doc: Document,
    collection: &Collection,
    lens_store: &Arc<dyn TransformStore>,
) -> query::error::Result<Document> {
    let fields = &collection.schema().fields;
    if !fields.iter().any(|field| field.function.is_some()) {
        return Ok(doc);
    }

    let input = crate::definition::lens::doc_to_lens_doc(&doc)
        .ok_or_else(|| QueryError::execution("failed to prepare document for function fields"))?;
    let mut applied = RapidHashSet::new();
    for field in fields {
        let Some(function) = &field.function else {
            continue;
        };
        if !applied.insert(function.transform.clone()) {
            continue;
        }

        let output = lens_store
            .transform_doc(
                &TransformId::new(function.transform.clone()),
                input.clone(),
                false,
            )
            .await
            .map_err(|error| {
                QueryError::execution(format!("function field {} failed: {error}", field.name))
            })?;

        for computed in fields.iter().filter(|candidate| {
            candidate
                .function
                .as_ref()
                .is_some_and(|candidate_function| {
                    candidate_function.transform == function.transform
                })
        }) {
            let value = output.get(&computed.name).cloned().unwrap_or_default();
            doc.set_virtual(
                computed.name.clone(),
                json_to_native_value(&value, &computed.name, collection.schema()),
            );
        }
    }

    Ok(doc)
}
