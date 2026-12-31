//! The source query a view stores, as an older version may have written it.

use schema::CollectionVersion;
use serde_json::{json, Value};

/// Finds the collections a source query reads.
pub trait SourceCollections {
    fn source_collection(&self, name_or_id: &str) -> Option<&CollectionVersion>;
}

impl SourceCollections for [CollectionVersion] {
    fn source_collection(&self, name_or_id: &str) -> Option<&CollectionVersion> {
        let named = |version: &&CollectionVersion| {
            [&version.name, &version.collection_id, &version.version_id]
                .into_iter()
                .any(|name| name == name_or_id)
        };
        self.iter()
            .filter(|version| version.is_active)
            .find(named)
            .or_else(|| self.iter().find(named))
    }
}

/// The collection the documents under `field` of `source` come from.
pub(crate) fn selected_from<'c, C>(
    source: &'c CollectionVersion,
    field: &str,
    collections: &'c C,
) -> Option<&'c CollectionVersion>
where
    C: SourceCollections + ?Sized,
{
    // The grouped documents are the collection's own.
    if field == "GROUP" {
        return Some(source);
    }
    match source.field_by_name(field)?.kind.relation_collection_id()? {
        // A relation to the type itself.
        "" => Some(source),
        id => collections.source_collection(id),
    }
}

/// Selects the members of every Blob `query` names alone, which was how a view
/// selected one before a Blob had members. Answers the first such field.
pub fn select_blob_members<C>(query: &mut Value, collections: &C) -> Option<String>
where
    C: SourceCollections + ?Sized,
{
    let name = query.get("Name").and_then(Value::as_str)?;
    let source = collections.source_collection(name)?;
    select_members_in(query, source, collections)
}

fn select_members_in<C>(
    query: &mut Value,
    source: &CollectionVersion,
    collections: &C,
) -> Option<String>
where
    C: SourceCollections + ?Sized,
{
    let mut first = None;
    let fields = query.get_mut("Fields").and_then(Value::as_array_mut)?;
    for field in fields {
        let Some(name) = field.get("Name").and_then(Value::as_str) else {
            continue;
        };
        let name = name.to_owned();
        let is_blob = source
            .field_by_name(&name)
            .is_some_and(|field| field.kind.is_blob());
        let named_alone = if is_blob {
            let has_members = field
                .get("Fields")
                .and_then(Value::as_array)
                .is_some_and(|members| !members.is_empty());
            (!has_members).then(|| {
                field["Fields"] =
                    json!([{ "Name": "hash" }, { "Name": "size" }, { "Name": "bytes" }]);
                name
            })
        } else {
            selected_from(source, &name, collections)
                .and_then(|related| select_members_in(field, related, collections))
        };
        first = first.or(named_alone);
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members() -> Value {
        json!([{ "Name": "hash" }, { "Name": "size" }, { "Name": "bytes" }])
    }

    #[test]
    fn a_blob_named_alone_gets_its_members_at_any_depth() {
        let collections = crate::parse_sdl(
            "type Shelf { name: String sign: Blob tomes: [Tome] } \
             type Tome { title: String cover: Blob shelf: Shelf }",
        )
        .unwrap();
        let mut query = json!({ "Name": "Shelf", "Fields": [
            { "Name": "name" },
            { "Name": "tomes", "Fields": [{ "Name": "title" }, { "Name": "cover", "Alias": "front" }] },
            { "Name": "sign", "Fields": [{ "Name": "size" }] },
        ]});

        let first = select_blob_members(&mut query, collections.as_slice());

        assert_eq!(first.as_deref(), Some("cover"));
        assert_eq!(
            query,
            json!({ "Name": "Shelf", "Fields": [
                { "Name": "name" },
                { "Name": "tomes", "Fields": [
                    { "Name": "title" },
                    { "Name": "cover", "Alias": "front", "Fields": members() },
                ] },
                { "Name": "sign", "Fields": [{ "Name": "size" }] },
            ]})
        );
        assert_eq!(
            select_blob_members(&mut query, collections.as_slice()),
            None
        );
    }
}
