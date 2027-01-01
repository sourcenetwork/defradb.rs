//! The source query a view stores, as an older version may have written it.

use std::sync::Arc;

use rapidhash::RapidHashMap;
use schema::{CollectionVersion, FieldDescription, FieldKind};
use serde_json::{json, Value};

use crate::blob_select::is_blob_field;
use crate::mapper::Select;

/// Finds the collections a source query reads.
pub trait SourceCollections {
    fn source_collection(&self, name_or_id: &str) -> Option<&CollectionVersion>;

    /// The type `relative_id` names among the types `host` was added with.
    fn added_with(&self, host: &CollectionVersion, relative_id: &str)
        -> Option<&CollectionVersion>;
}

/// Whether `version` is the type `relative_id` names among those added with `host`.
pub(crate) fn is_added_with(
    version: &CollectionVersion,
    host: &CollectionVersion,
    relative_id: &str,
) -> bool {
    match (&host.collection_set, &version.collection_set) {
        (Some(host), Some(set)) => {
            host.collection_set_id == set.collection_set_id
                && set.relative_id.to_string() == relative_id
        }
        _ => false,
    }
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

    fn added_with(
        &self,
        host: &CollectionVersion,
        relative_id: &str,
    ) -> Option<&CollectionVersion> {
        self.iter()
            .find(|version| is_added_with(version, host, relative_id))
    }
}

impl SourceCollections for RapidHashMap<String, Arc<CollectionVersion>> {
    fn source_collection(&self, name_or_id: &str) -> Option<&CollectionVersion> {
        self.get(name_or_id)
            .or_else(|| {
                self.values().find(|version| {
                    version.collection_id == name_or_id || version.version_id == name_or_id
                })
            })
            .map(Arc::as_ref)
    }

    fn added_with(
        &self,
        host: &CollectionVersion,
        relative_id: &str,
    ) -> Option<&CollectionVersion> {
        self.values()
            .map(Arc::as_ref)
            .find(|version| is_added_with(version, host, relative_id))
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
    let kind = &source.field_by_name(field)?.kind;
    let id = kind.relation_collection_id()?;
    if id.is_empty() {
        // A relation to the type itself.
        return Some(source);
    }
    if !matches!(kind, FieldKind::SelfRef { .. }) {
        return collections.source_collection(id);
    }
    let version = collections.added_with(source, id)?;
    collections
        .source_collection(&version.collection_id)
        .or(Some(version))
}

/// The documents a selection reads.
#[derive(Clone)]
pub(crate) struct Documents<'c> {
    pub(crate) collection: &'c CollectionVersion,
    /// The parts of a view's source query that give them: it may rename their fields.
    source: Vec<&'c Value>,
}

impl<'c> Documents<'c> {
    pub(crate) fn of(collection: &'c CollectionVersion) -> Self {
        Self {
            collection,
            source: collection.query.iter().map(|view| &view.query).collect(),
        }
    }

    /// The field that is answered as `name`.
    pub(crate) fn field(&self, name: &str) -> Option<&'c FieldDescription> {
        schema::answered_field(self.collection, self.given(name).first().copied(), name)
    }

    pub(crate) fn is_blob(&self, name: &str) -> bool {
        self.field(name).is_some_and(|field| field.kind.is_blob())
    }

    /// The documents that `nested`, a field of these, reads.
    pub(crate) fn read_by<C>(&self, nested: &Select, collections: &'c C) -> Option<Self>
    where
        C: SourceCollections + ?Sized,
    {
        if nested.general_join.is_some() {
            return collections
                .source_collection(&nested.collection_name)
                .map(Self::of);
        }
        let name = &nested.field.name;
        if name == "GROUP" {
            return Some(self.clone());
        }
        let field = self.field(name)?;
        Some(Self {
            collection: selected_from(self.collection, &field.name, collections)?,
            source: self.given(name),
        })
    }

    fn given(&self, name: &str) -> Vec<&'c Value> {
        self.source
            .iter()
            .filter_map(|part| part.get("Fields").and_then(Value::as_array))
            .flatten()
            .filter(|field| schema::returned_name(field) == name)
            .collect()
    }
}

/// The first Blob `query` asks for two different members under one name, and that name.
pub fn shared_blob_member<C>(query: &Value, collections: &C) -> Option<(String, String)>
where
    C: SourceCollections + ?Sized,
{
    let name = query.get("Name").and_then(Value::as_str)?;
    let source = collections.source_collection(name)?;
    shared_member_in(query, source, collections)
}

fn shared_member_in<C>(
    query: &Value,
    source: &CollectionVersion,
    collections: &C,
) -> Option<(String, String)>
where
    C: SourceCollections + ?Sized,
{
    let fields = query.get("Fields").and_then(Value::as_array)?;
    fields.iter().find_map(|field| {
        let name = field.get("Name").and_then(Value::as_str)?;
        if !is_blob_field(source, name) {
            let related = selected_from(source, name, collections)?;
            return shared_member_in(field, related, collections);
        }
        let members = field.get("Fields").and_then(Value::as_array)?;
        let differ = |one: &Value, other: &Value| {
            ["Name", "Arguments"]
                .into_iter()
                .any(|key| one.get(key) != other.get(key))
        };
        let shared = members.iter().enumerate().find_map(|(at, member)| {
            let name = schema::returned_name(member);
            members[..at]
                .iter()
                .any(|earlier| schema::returned_name(earlier) == name && differ(earlier, member))
                .then_some(name)
        })?;
        Some((format!("{}.{name}", source.name), shared.to_string()))
    })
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
