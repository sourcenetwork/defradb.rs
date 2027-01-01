//! The selection a materialized view's cache is built from.
//!
//! A view's items are what its query returns after its transform, so the
//! cache selects every field the view declares, Go's maximal select, not only
//! the fields of the source query: a field a lens adds is one the source never
//! names. A relation field keeps the inner selection its source query gives it.

use rapidhash::{HashMapExt, RapidHashMap};
use schema::CollectionVersion;
use serde_json::Value;

use crate::error::{Error, Result};

/// The field list of the query that fills `view`'s cache, from its stored
/// source `query` (a Select JSON). It is query text, so every name it is made
/// of is checked first: a stored definition that holds a name that is not a
/// GraphQL name is refused, never run.
pub fn cache_selection(view: &CollectionVersion, query: &Value) -> Result<String> {
    let own_names = std::iter::once(&view.name).chain(view.fields.iter().map(|field| &field.name));
    if let Some(refusal) = own_names
        .filter(|name| !schema::is_name(name))
        .map(|name| schema::name_refusal(name))
        .next()
        .or_else(|| schema::query_select_refusal(query))
    {
        return Err(Error::InvalidName(refusal));
    }
    let inner = relation_selections(query)?;
    let fields: Vec<String> = view
        .fields
        .iter()
        .filter(|field| !field.name.starts_with('_'))
        .filter_map(|field| {
            if field.kind.is_relation() {
                inner
                    .get(field.name.as_str())
                    .map(|inner| format!("{} {{ {inner} }}", field.name))
            } else {
                Some(field.name.clone())
            }
        })
        .collect();
    Ok(fields.join(" "))
}

/// Each relation field of the source query, by the name it is returned
/// under, with its inner field list.
fn relation_selections(query: &Value) -> Result<RapidHashMap<&str, String>> {
    let source_fields = query
        .get("Fields")
        .and_then(Value::as_array)
        .ok_or(Error::MissingSourceFields)?;
    let mut selections = RapidHashMap::new();
    for field in source_fields {
        let Some(inner) = field.get("Fields").and_then(Value::as_array) else {
            continue;
        };
        let name = field
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let returned_as = field.get("Alias").and_then(Value::as_str).unwrap_or(name);
        let inner: Vec<String> = inner
            .iter()
            .map(|inner| {
                let name = inner
                    .get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                match inner.get("Alias").and_then(Value::as_str) {
                    // The view's type declares an aggregate by its output name.
                    Some(alias) if inner.get("Targets").is_some() => alias.to_string(),
                    Some(alias) => format!("{alias}: {name}"),
                    None => name.to_string(),
                }
            })
            .collect();
        selections.insert(returned_as, inner.join(" "));
    }
    Ok(selections)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn view() -> CollectionVersion {
        query::parse_sdl("type Item { sku: String } type Lines { total: Int items: [Item] }")
            .unwrap()
            .into_iter()
            .find(|collection| collection.name == "Lines")
            .unwrap()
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
            cache_selection(&view(), &source(json!({"Name": "sku", "Alias": "code"}))).unwrap(),
            "items { code: sku } total"
        );
        for inner in [
            json!({"Name": "sku", "Alias": "x } other: Item { sku"}),
            json!({"Name": "sku } other: Item { sku", "Alias": null}),
        ] {
            let error = cache_selection(&view(), &source(inner.clone())).unwrap_err();
            assert!(
                error.to_string().contains("Names must match"),
                "{inner}: {error}"
            );
        }
    }
}
