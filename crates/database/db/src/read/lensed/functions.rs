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
    doc: Document,
    schema: &CollectionVersion,
    lens_store: &Arc<dyn TransformStore>,
    scope: &FunctionFields,
) -> query::error::Result<Document> {
    // A scan reads every stored document before the permission filter drops
    // the ones the caller may not read. A policy-gated collection therefore
    // computes nothing here: its plan computes inside the permission filter,
    // on the documents it admits, so a document nobody may read is never
    // transformed. A read that decides access itself computes on the
    // admitted documents through `apply_function_fields_authorized` instead:
    // a CID read (`runner/version.rs`) and a top-level aggregate
    // (`runner/query/aggregate.rs`) in the query runner, through
    // `compute_function_fields`, and an anchored historical read in
    // `get_document_at_anchor`.
    if schema.policy.is_some() {
        return Ok(doc);
    }
    let redact_output = redacted_output(schema);
    apply_function_fields_with_redaction(doc, schema, lens_store, scope, redact_output).await
}

/// Whether a transform's output belongs in a type-mismatch error, or a guest
/// error's text in a failed one: it does not for a collection whose documents
/// a caller may be denied.
pub(crate) fn redacted_output(schema: &CollectionVersion) -> bool {
    schema.policy.is_some()
}

/// Whether a read of `schema` runs a transform on the documents it hands out.
/// A transform reads every stored field, so such a read cannot be narrowed to
/// the fields the request selects.
pub(crate) fn computes_at_read(schema: &CollectionVersion, scope: &FunctionFields) -> bool {
    schema.policy.is_none()
        && schema
            .fields
            .iter()
            .any(|field| field.function.is_some() && scope.computes(&field.name))
}

/// Whether `schema` declares a function field. A reader that hands out stored
/// documents only, such as a raw scan, must decline a collection that has one:
/// its values are computed here and stored nowhere.
pub(crate) fn declares_function_field(schema: &CollectionVersion) -> bool {
    schema.fields.iter().any(|field| field.function.is_some())
}

/// Compute function fields for a document the caller was already allowed to
/// read: a document the plan's permission filter admitted, a write's response,
/// or a historical read the query path authorized before asking for it. A
/// policy-gated collection's error text is still held back, because the caller
/// may be denied other documents of it and must not learn their values.
pub(crate) async fn apply_function_fields_authorized(
    doc: Document,
    schema: &CollectionVersion,
    lens_store: &Arc<dyn TransformStore>,
    scope: &FunctionFields,
) -> query::error::Result<Document> {
    apply_function_fields_with_redaction(doc, schema, lens_store, scope, redacted_output(schema))
        .await
}

async fn apply_function_fields_with_redaction(
    mut doc: Document,
    schema: &CollectionVersion,
    lens_store: &Arc<dyn TransformStore>,
    scope: &FunctionFields,
    redact_output: bool,
) -> query::error::Result<Document> {
    let fields = &schema.fields;
    let named = |field: &&FieldDescription| field.function.is_some() && scope.computes(&field.name);
    if !fields.iter().any(|field| named(&field)) {
        return Ok(doc);
    }

    // A transform reads the document's stored fields only: a document read
    // with a computed value already in it — an update's scoped read hands one
    // back — must not feed that value into its own transform, or a second
    // computation would derive from the first.
    let mut input = crate::definition::lens::doc_to_lens_doc(&doc)
        .ok_or_else(|| QueryError::execution("failed to prepare document for function fields"))?;
    for field in fields.iter().filter(|field| field.function.is_some()) {
        input.remove(&field.name);
    }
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
                // A guest error may quote a stored value, and a redacted read
                // runs before the caller's access is decided: name the field
                // and nothing the transform touched.
                if redact_output {
                    QueryError::execution(format!(
                        "function field {} failed to compute",
                        field.name
                    ))
                } else {
                    QueryError::execution(format!("function field {} failed: {error}", field.name))
                }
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
                computed_value(&value, computed, schema, redact_output)?,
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
    redact_output: bool,
) -> query::error::Result<NormalValue> {
    // A transform that omits the field answers null. That is a value of a
    // nillable kind and a misfit of a non-null one: `score: Int!` is an
    // accepted declaration, so the answer must honour it like any other.
    if value.is_null() {
        return if field.kind.is_nillable() {
            Ok(NormalValue::Null)
        } else {
            Err(misfit(value, field, redact_output))
        };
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
    fitted.ok_or_else(|| misfit(value, field, redact_output))
}

/// The query error a transform's output that does not fit `field` becomes. A
/// gated collection's error names no value: its caller may be denied other
/// documents of it and must not learn their values.
fn misfit(value: &JsonValue, field: &FieldDescription, redact_output: bool) -> QueryError {
    if redact_output {
        return QueryError::execution(format!(
            "function field {} returned a value that does not fit its declared type {}",
            field.name,
            field.kind.graphql_type_name()
        ));
    }
    QueryError::execution(format!(
        "function field {} returned {value}, which does not fit its declared type {}",
        field.name,
        field.kind.graphql_type_name()
    ))
}

#[cfg(test)]
#[path = "../../../tests/read/lensed_functions.rs"]
mod tests;
