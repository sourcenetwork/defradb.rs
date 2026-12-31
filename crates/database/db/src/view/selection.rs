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
pub(crate) fn cache_selection(view: &CollectionVersion, query: &Value) -> Result<String> {
    let own_names = std::iter::once(&view.name).chain(view.fields.iter().map(|field| &field.name));
    if let Some(refusal) = own_names
        .filter(|name| !schema::is_name(name))
        .map(|name| schema::name_refusal(name))
        .next()
        .or_else(|| schema::query_select_refusal(query))
    {
        return Err(Error::Other(refusal));
    }
    let inner = relation_selections(query)?;
    let fields: Vec<String> = view
        .fields
        .iter()
        .filter(|field| !field.name.starts_with('_'))
        .filter_map(|field| {
            let selected = inner.get(field.name.as_str());
            if field.kind.is_blob() {
                // A bare Blob select is refused; its identity answers without bytes.
                let inner = selected.map_or("hash size", String::as_str);
                Some(format!("{} {{ {inner} }}", field.name))
            } else if field.kind.is_relation() {
                // A relation the source does not select is left out: selecting
                // its bare name would read a relation the query never asked for.
                selected.map(|inner| format!("{} {{ {inner} }}", field.name))
            } else {
                Some(field.name.clone())
            }
        })
        .collect();
    Ok(fields.join(" "))
}

/// Each field of the source query that names subfields, by the name it is
/// returned under, with its inner field list.
fn relation_selections(query: &Value) -> Result<RapidHashMap<&str, String>> {
    let source_fields = query
        .get("Fields")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Other("view QuerySource.Query missing 'Fields' array".to_string()))?;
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
                let call = match arguments(inner) {
                    Some(arguments) if !arguments.is_empty() => format!("{name}({arguments})"),
                    _ => name.to_string(),
                };
                match inner.get("Alias").and_then(Value::as_str) {
                    Some(alias) => format!("{alias}: {call}"),
                    None => call,
                }
            })
            .collect();
        selections.insert(returned_as, inner.join(" "));
    }
    Ok(selections)
}

/// A stored member's arguments as GraphQL writes them, `offset` first and
/// `length` dropped when it is null. The order is named here because the map
/// holding them sorts, and a stored query should not read differently for it.
fn arguments(member: &Value) -> Option<String> {
    let arguments = member.get("Arguments")?.as_object()?;
    let named = ["offset", "length"];
    let ordered = named
        .iter()
        .filter_map(|name| Some((*name, arguments.get(*name)?)))
        .chain(
            arguments
                .iter()
                .filter(|(name, _)| !named.contains(&name.as_str()))
                .map(|(name, value)| (name.as_str(), value)),
        )
        .filter(|(_, value)| !value.is_null())
        .map(|(name, value)| format!("{name}: {value}"));
    Some(ordered.collect::<Vec<_>>().join(", "))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    // In the order `parse_sdl` keeps, so the expected selections read as written.
    const RECORDING_SDL: &str = "type Recording { audio: Blob title: String }";

    fn parsed(query: &str) -> Value {
        let select = query::parse_query_with_limits(query, None, query::QueryLimits::default())
            .unwrap()
            .remove(0);
        query::select_to_go_json(&select)
    }

    fn recording() -> CollectionVersion {
        query::parse_sdl(RECORDING_SDL).unwrap().remove(0)
    }

    #[test]
    fn a_blob_of_the_source_query_keeps_the_members_it_stores() {
        let selection = cache_selection(
            &recording(),
            &parsed("query { Recording { title audio { hash size bytes } } }"),
        )
        .unwrap();

        assert_eq!(selection, "audio { hash size bytes } title");
    }

    #[test]
    fn a_lens_added_blob_selects_its_identity_members() {
        let selection =
            cache_selection(&recording(), &parsed("query { Recording { title } }")).unwrap();

        assert_eq!(selection, "audio { hash size } title");
    }

    #[test]
    fn a_stored_blob_slice_is_read_as_the_call_that_produced_it() {
        let selection = cache_selection(
            &recording(),
            &parsed("query { Recording { title audio { bytes(offset: 1, length: 2) } } }"),
        )
        .unwrap();

        assert_eq!(selection, "audio { bytes(offset: 1, length: 2) } title");
    }

    #[test]
    fn a_relation_the_source_does_not_select_is_left_out() {
        let view = query::parse_sdl(
            "type BookView { title: String author: Author } type Author { name: String }",
        )
        .unwrap()
        .remove(0);
        let selection = cache_selection(&view, &parsed("query { Book { title } }")).unwrap();

        assert_eq!(selection, "title");
    }

    #[test]
    fn a_stored_open_ended_slice_drops_its_null_length() {
        let selection = cache_selection(
            &recording(),
            &parsed("query { Recording { title audio { bytes(offset: 1) } } }"),
        )
        .unwrap();

        assert_eq!(selection, "audio { bytes(offset: 1) } title");
    }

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
