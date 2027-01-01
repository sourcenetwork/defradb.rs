//! The selection a materialized view's cache is built from.
//!
//! A view's items are what its query returns after its transform, so the
//! cache selects every field the view declares, Go's maximal select, not only
//! the fields of the source query: a field a lens adds is one the source never
//! names. The same holds for the related types, as deep as the source query goes. They
//! also keep the names only the source gives, which a view answers too.

use schema::CollectionVersion;
use serde_json::Value;

use crate::error::{Error, Result};

/// The field list of the query that fills `view`'s cache, from its stored
/// source `query` (a Select JSON). It is query text, so every name it is made
/// of is checked first: a stored definition that holds a name that is not a
/// GraphQL name is refused, never run.
pub(crate) fn cache_selection(
    view: &CollectionVersion,
    query: &Value,
    collections: &[CollectionVersion],
) -> Result<String> {
    if let Some(refusal) = schema::query_select_refusal(query) {
        return Err(Error::Other(refusal));
    }
    let source_fields = query
        .get("Fields")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Other("view QuerySource.Query missing 'Fields' array".to_string()))?;
    // A cached row has an ID of its own, so the source document's is left out.
    let source_fields: Vec<Value> = source_fields
        .iter()
        .filter(|field| !schema::returned_name(field).starts_with('_'))
        .cloned()
        .collect();
    Ok(declared_fields(view, &source_fields, collections)?.join(" "))
}

/// The fields the type `declared` has, as the view answers them. A relation is left
/// out when the source does not select it, which also ends a cycle of types.
fn declared_fields(
    declared: &CollectionVersion,
    source_fields: &[Value],
    collections: &[CollectionVersion],
) -> Result<Vec<String>> {
    let names = std::iter::once(&declared.name).chain(declared.fields.iter().map(|f| &f.name));
    if let Some(name) = names.into_iter().find(|name| !schema::is_name(name)) {
        return Err(Error::Other(schema::name_refusal(name)));
    }
    let mut selected = Vec::new();
    for field in &declared.fields {
        let source = source_fields
            .iter()
            .find(|source| schema::returned_name(source) == field.name);
        if !field.kind.is_relation() {
            if !field.name.starts_with('_') || source.is_some() {
                selected.push(field.name.clone());
            }
            continue;
        }
        let Some(inner) = source
            .and_then(|source| source.get("Fields"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        // The source may give one relation the name of another.
        let read = schema::answered_field(declared, source, &field.name).unwrap_or(field);
        let inner = match schema::related_collection(declared, &read.kind, collections) {
            Some(related) => related_fields(related, inner, collections)?,
            None => inner.iter().map(as_given).collect::<Vec<_>>().join(" "),
        };
        if !inner.is_empty() {
            selected.push(format!("{} {{ {inner} }}", field.name));
        }
    }
    Ok(selected)
}

/// The fields kept of a related document.
fn related_fields(
    related: &CollectionVersion,
    source_fields: &[Value],
    collections: &[CollectionVersion],
) -> Result<String> {
    let mut selected = declared_fields(related, source_fields, collections)?;
    for source in source_fields {
        let name = schema::returned_name(source);
        let every_type_has_it = matches!(name, "_docID" | "_deleted" | "__typename" | "_version");
        let is_kept = match related.field_by_name(name) {
            // `publisher: title` gives a plain value under the name of a relation.
            Some(field) => field.kind.is_relation() && source.get("Fields").is_none(),
            // A type made for the view answers nothing it does not declare.
            None => every_type_has_it || !related.is_embedded_only,
        };
        if is_kept {
            selected.push(as_given(source));
        }
    }
    Ok(selected.join(" "))
}

/// A field of the source query as the view's own documents hold it.
fn as_given(source: &Value) -> String {
    let name = schema::returned_name(source);
    match source.get("Fields").and_then(Value::as_array) {
        Some(inner) => {
            let inner: Vec<String> = inner.iter().map(as_given).collect();
            format!("{name} {{ {} }}", inner.join(" "))
        }
        None => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn select(source: &serde_json::Value) -> Result<String> {
        let collections = query::parse_sdl(
            "type Item { code: String lens: Int order: Lines } type Lines { total: Int items: [Item] }",
        )
        .unwrap();
        let view = collections.iter().find(|c| c.name == "Lines").unwrap();
        cache_selection(view, source, &collections)
    }

    fn source(inner: serde_json::Value) -> serde_json::Value {
        json!({
            "Name": "Orders",
            "Alias": null,
            "Fields": [
                {"Name": "total", "Alias": null},
                {"Name": "items", "Alias": null, "Fields": [inner]},
            ],
        })
    }

    /// The text is made of the names the source query holds, so one that is
    /// not a name is refused and never becomes part of it.
    #[test]
    fn the_selection_is_made_only_of_names() {
        assert_eq!(
            select(&source(json!({"Name": "sku", "Alias": "code"}))).unwrap(),
            "items { code lens } total"
        );
        for inner in [
            json!({"Name": "sku", "Alias": "x } other: Item { sku"}),
            json!({"Name": "sku } other: Item { sku", "Alias": null}),
        ] {
            let error = select(&source(inner.clone())).unwrap_err();
            assert!(
                error.to_string().contains("Names must match"),
                "{inner}: {error}"
            );
        }
    }
}
