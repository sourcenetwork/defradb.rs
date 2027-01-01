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

/// A view stored from now on names a Blob's members, each once, as a query has to.
pub fn check_blob_members_named(
    views: &[&CollectionVersion],
    collections: &[CollectionVersion],
) -> Result<()> {
    for source in views.iter().filter_map(|view| view.query.as_ref()) {
        let mut selected = source.query.clone();
        if let Some(field) = query::select_blob_members(&mut selected, collections) {
            return Err(query::QueryError::blob_needs_subfields(&field).into());
        }
        if let Some((field, name)) = query::shared_blob_member(&source.query, collections) {
            return Err(query::QueryError::blob_members_share_a_name(&field, &name).into());
        }
    }
    Ok(())
}

/// The field list of the query that fills `view`'s cache, from its stored
/// source `query` (a Select JSON). It is query text, so every name it is made
/// of is checked first: a stored definition that holds a name that is not a
/// GraphQL name is refused, never run.
pub fn cache_selection(
    view: &CollectionVersion,
    query: &Value,
    collections: &[CollectionVersion],
) -> Result<String> {
    if let Some(refusal) = schema::query_select_refusal(query) {
        return Err(Error::InvalidName(refusal));
    }
    let source_fields = query
        .get("Fields")
        .and_then(Value::as_array)
        .ok_or(Error::MissingSourceFields)?;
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
        return Err(Error::InvalidName(schema::name_refusal(name)));
    }
    let mut selected = Vec::new();
    for field in &declared.fields {
        let source = source_fields
            .iter()
            .find(|source| schema::returned_name(source) == field.name);
        // The source may give one field the name of another.
        let read = schema::answered_field(declared, source, &field.name).unwrap_or(field);
        if read.kind.is_blob() || !field.kind.is_relation() {
            if !field.name.starts_with('_') || source.is_some() {
                selected.push(match read.kind.is_blob() {
                    true => format!("{} {{ {} }}", field.name, blob_members(source)),
                    false => field.name.clone(),
                });
            }
            continue;
        }
        let Some(inner) = source
            .and_then(|source| source.get("Fields"))
            .and_then(Value::as_array)
        else {
            continue;
        };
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

/// A bare Blob is refused. One the source does not select, which a lens may add,
/// answers its identity without bytes.
fn blob_members(source: Option<&Value>) -> String {
    source
        .and_then(|source| source.get("Fields"))
        .and_then(Value::as_array)
        .filter(|members| !members.is_empty())
        .map_or_else(
            || "hash size local".to_owned(),
            |members| members.iter().map(as_given).collect::<Vec<_>>().join(" "),
        )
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

    // In the order `parse_sdl` keeps, so the expected selections read as written.
    const RECORDING_SDL: &str = "type Recording { audio: Blob title: String }";

    fn parsed(query: &str) -> Value {
        let select = query::parse_query_with_limits(query, None, query::QueryLimits::default())
            .unwrap()
            .remove(0);
        query::select_to_go_json(&select)
    }

    /// The selection for the view `name` of `sdl` over the source `query`.
    fn selection_of(name: &str, sdl: &str, query: &str) -> String {
        let collections = query::parse_sdl(sdl).unwrap();
        let view = collections.iter().find(|c| c.name == name).unwrap();
        cache_selection(view, &parsed(query), &collections).unwrap()
    }

    #[test]
    fn a_blob_of_the_source_query_keeps_the_members_it_stores() {
        let selection = selection_of(
            "Recording",
            RECORDING_SDL,
            "query { Recording { title audio { hash size bytes } } }",
        );

        assert_eq!(selection, "audio { hash size bytes } title");
    }

    #[test]
    fn a_lens_added_blob_selects_its_identity_members() {
        let selection = selection_of("Recording", RECORDING_SDL, "query { Recording { title } }");

        assert_eq!(selection, "audio { hash size local } title");
    }

    #[test]
    fn a_stored_blob_slice_selects_only_its_member_names() {
        let selection = selection_of(
            "Recording",
            RECORDING_SDL,
            "query { Recording { title audio { bytes(offset: 1, length: 2) } } }",
        );

        assert_eq!(selection, "audio { bytes } title");
    }

    #[test]
    fn a_stored_open_ended_slice_selects_only_its_member_names() {
        let selection = selection_of(
            "Recording",
            RECORDING_SDL,
            "query { Recording { title audio { bytes(offset: 1) } } }",
        );

        assert_eq!(selection, "audio { bytes } title");
    }

    #[test]
    fn a_relation_with_a_blob_inside_writes_the_blobs_members() {
        let selection = selection_of(
            "TrackView",
            "type Author { name: String avatar: Blob } type TrackView { author: Author title: String }",
            "query { Track { title author { name avatar { hash size bytes } } } }",
        );

        assert_eq!(
            selection,
            "author { avatar { hash size bytes } name } title"
        );
    }

    #[test]
    fn a_renamed_blob_inside_a_relation_is_asked_for_by_its_new_name() {
        let selection = selection_of(
            "TrackView",
            "type TrackView { title: String author: Author } type Author { face: Blob }",
            "query { Track { title author { face: avatar { size } } } }",
        );

        assert_eq!(selection, "author { face { size } } title");
    }

    #[test]
    fn a_relation_the_source_does_not_select_is_left_out() {
        let selection = selection_of(
            "BookView",
            "type BookView { title: String author: Author } type Author { name: String }",
            "query { Book { title } }",
        );

        assert_eq!(selection, "title");
    }

    #[test]
    fn a_blob_a_collection_as_related_type_does_not_name_is_asked_for_by_its_new_name() {
        let sdl = "type Author { name: String avatar: Blob book: Book } \
                   type Book { title: String author: Author } \
                   type TrackView { title: String author: Author }";
        for (given, asked) in [
            // The name of a plain field, of a relation and of none.
            ("name: avatar { hash size }", "name { hash size }"),
            ("book: avatar { size }", "book { size }"),
            ("face: avatar { bytes }", "face { bytes }"),
        ] {
            let query = format!("query {{ Track {{ author {{ {given} }} }} }}");
            let selection = selection_of("TrackView", sdl, &query);
            assert!(selection.contains(asked), "{given}: {selection}");
        }

        let selection = selection_of(
            "TrackView",
            sdl,
            "query { Track { author { avatar: name } } }",
        );
        assert_eq!(selection, "author { avatar name } title");
    }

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
