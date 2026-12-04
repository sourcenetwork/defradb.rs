//! Computed fields backed by registered Lens transforms.

use std::sync::Arc;

use document::{Document, NormalValue};
use lens::{TransformId, TransformStore};
use query::error::QueryError;
use query::function_fields::FunctionFields;
use rapidhash::{HashSetExt, RapidHashSet};
use schema::{CollectionVersion, FieldDescription, FieldKind, ScalarKind};
use serde_json::Value as JsonValue;

use crate::definition::migration::helpers::json_to_native_value;

/// Compute the `@function` fields of `schema` that `scope` names into `doc`,
/// without changing stored state. A transform runs only when one of its
/// fields is named, and sets only named fields, so a field no request
/// references never runs its transform nor fails a read. `doc` must hold
/// every stored field: a transform reads the whole document.
pub(crate) async fn apply_function_fields(
    mut doc: Document,
    schema: &CollectionVersion,
    lens_store: &Arc<dyn TransformStore>,
    scope: &FunctionFields,
) -> query::error::Result<Document> {
    let fields = &schema.fields;
    let named = |field: &&FieldDescription| field.function.is_some() && scope.computes(&field.name);
    if !fields.iter().any(|field| named(&field)) {
        return Ok(doc);
    }

    let input = crate::definition::lens::doc_to_lens_doc(&doc)
        .ok_or_else(|| QueryError::execution("failed to prepare document for function fields"))?;
    let mut applied = RapidHashSet::new();
    for field in fields.iter().filter(named) {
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

        for computed in fields.iter().filter(named).filter(|candidate| {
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
                computed_value(&value, computed, schema)?,
            );
        }
    }

    Ok(doc)
}

/// A transform's output for `field` as a value of its declared kind. An output
/// that does not fit the kind is a query error naming the field, never a
/// coerced or null value.
fn computed_value(
    value: &JsonValue,
    field: &FieldDescription,
    schema: &CollectionVersion,
) -> query::error::Result<NormalValue> {
    if value.is_null() {
        return Ok(NormalValue::Null);
    }
    let fitted = match &field.kind {
        FieldKind::Scalar(scalar)
            if !matches!(
                scalar.base_kind(),
                ScalarKind::NillableJson | ScalarKind::None
            ) =>
        {
            document::encoding::json_to_normal_value_for_kind(value, scalar)
        }
        FieldKind::ScalarArray(array) => {
            document::encoding::json_to_normal_value_for_array_kind(value, array)
        }
        _ => Some(json_to_native_value(value, &field.name, schema)),
    };
    fitted.ok_or_else(|| {
        QueryError::execution(format!(
            "function field {} returned {value}, which does not fit its declared type {}",
            field.name,
            field.kind.graphql_type_name()
        ))
    })
}

#[cfg(test)]
#[path = "../../../tests/read/lensed_functions.rs"]
mod tests;
