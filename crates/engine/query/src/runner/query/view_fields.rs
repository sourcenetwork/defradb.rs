//! The related documents a view answers. They are stored values under the view's own
//! names, so no plan node gives them the names a query asks for or reads their Blobs.

use std::sync::Arc;

use rapidhash::RapidHashMap;
use schema::CollectionVersion;
use serde_json::{Map, Value as JsonValue};

use crate::document::{project_blob_partial, BlobRead};
use crate::error::{QueryError, Result};
use crate::mapper::{BlobSelection, Requestable, Select};
use crate::view_source::Documents;

type Collections = RapidHashMap<String, Arc<CollectionVersion>>;

/// Leaves in each row's related documents what `select` asks for, under its names.
/// A Blob read that is refused is left out and added to `refusals`.
pub(super) fn select_related_fields(
    rows: &mut [JsonValue],
    select: &Select,
    view: &CollectionVersion,
    collections: &Collections,
    refusals: &mut Vec<QueryError>,
) -> Result<()> {
    let fields = asked_for(
        select.fields.iter(),
        Some(&Documents::of(view)),
        collections,
    )?;
    select_related(rows, &fields, refusals);
    Ok(())
}

fn select_related(rows: &mut [JsonValue], fields: &[Asked<'_>], refusals: &mut Vec<QueryError>) {
    for row in rows.iter_mut().filter_map(JsonValue::as_object_mut) {
        for asked in fields {
            let (Some(value), Some(nested)) = (row.get_mut(asked.output), &asked.nested) else {
                continue;
            };
            match value {
                // The plan rendered the grouped rows, but not their related documents.
                JsonValue::Array(grouped) if asked.stored == "GROUP" => {
                    select_related(grouped, nested, refusals);
                }
                _ => select_fields(value, nested, refusals),
            }
        }
    }
}

/// One key of an answered document.
struct Asked<'a> {
    stored: &'a str,
    output: &'a str,
    nested: Option<Vec<Asked<'a>>>,
    blob: Option<BlobRead>,
}

/// What the selections with one output name ask for together.
struct Key<'a> {
    first: &'a Requestable,
    inner: Vec<&'a Requestable>,
    blob: Option<BlobSelection>,
}

/// Selections with the same output name are one key with the fields of them all.
fn asked_for<'a, 'c>(
    fields: impl Iterator<Item = &'a Requestable>,
    documents: Option<&Documents<'c>>,
    collections: &'c Collections,
) -> Result<Vec<Asked<'a>>> {
    let mut keys: Vec<Key<'a>> = Vec::new();
    for requestable in fields {
        let (inner, blob) = match requestable {
            Requestable::Select(nested) => (nested.fields.iter().collect(), None),
            Requestable::Blob(blob) => (Vec::new(), Some(blob)),
            _ => (Vec::new(), None),
        };
        let known = keys
            .iter_mut()
            .find(|key| output_name(key.first) == output_name(requestable));
        match known {
            Some(key) => {
                key.inner.extend(inner);
                if let (Some(earlier), Some(blob)) = (&mut key.blob, blob) {
                    earlier.merge(blob);
                }
            }
            None => keys.push(Key {
                first: requestable,
                inner,
                blob: blob.map(|blob| (**blob).clone()),
            }),
        }
    }
    keys.into_iter()
        .map(|key| {
            let nested = match key.first {
                Requestable::Select(nested) => {
                    let related =
                        documents.and_then(|documents| documents.read_by(nested, collections));
                    Some(asked_for(
                        key.inner.into_iter(),
                        related.as_ref(),
                        collections,
                    )?)
                }
                _ => None,
            };
            let blob = match documents.zip(key.blob) {
                Some((documents, blob)) => Some(read_of(&blob, documents)?),
                None => None,
            };
            Ok(Asked {
                stored: stored_name(key.first),
                output: output_name(key.first),
                nested,
                blob,
            })
        })
        .collect()
}

/// Two selections of one Blob may each be right and still share a name.
fn read_of(blob: &BlobSelection, documents: &Documents<'_>) -> Result<BlobRead> {
    let collection = &documents.collection.name;
    match blob.shared_name() {
        Some(shared) => {
            let field = format!("{collection}.{}", blob.field.name);
            Err(QueryError::blob_members_share_a_name(&field, shared))
        }
        None => Ok(blob.read(collection)),
    }
}

fn select_fields(value: &mut JsonValue, fields: &[Asked<'_>], refusals: &mut Vec<QueryError>) {
    match value {
        JsonValue::Array(items) => {
            for item in items {
                select_fields(item, fields, refusals);
            }
        }
        JsonValue::Object(stored) => {
            let mut answer = Map::new();
            for (position, asked) in fields.iter().enumerate() {
                let asked_again = fields[position + 1..]
                    .iter()
                    .any(|later| later.stored == asked.stored);
                let value = if asked_again {
                    stored.get(asked.stored).cloned()
                } else {
                    stored.remove(asked.stored)
                };
                let Some(mut value) = value else {
                    continue;
                };
                if let Some(nested) = &asked.nested {
                    select_fields(&mut value, nested, refusals);
                }
                if let Some(read) = &asked.blob {
                    let (projected, refusal) = project_blob_partial(&value, read, None);
                    value = projected;
                    refusals.extend(refusal.map(QueryError::from));
                }
                answer.insert(asked.output.to_owned(), value);
            }
            *stored = answer;
        }
        _ => {}
    }
}

/// The key `requestable` has in a stored document.
fn stored_name(requestable: &Requestable) -> &str {
    match requestable {
        Requestable::Field(field) => &field.name,
        Requestable::Select(nested) => &nested.field.name,
        Requestable::Blob(blob) => &blob.field.name,
        _ => output_name(requestable),
    }
}

fn output_name(requestable: &Requestable) -> &str {
    match requestable {
        Requestable::Field(field) => field.output_name(),
        Requestable::Select(nested) => nested.field.output_name(),
        Requestable::Blob(blob) => blob.field.output_name(),
        Requestable::Aggregate(aggregate) => aggregate.output_name(),
        Requestable::Similarity(similarity) => similarity.output_name(),
        Requestable::FullTextSearch(search) => search.output_name(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::mapper::{BlobSlice, Field};

    /// Reads `author { name avatar { size bytes(offset: ..) } }` of a `BookView`.
    fn read(rows: JsonValue, slice: BlobSlice) -> (JsonValue, Vec<String>) {
        let collections: Collections = crate::parse_sdl(
            "type BookView { title: String author: AuthorView } \
             type AuthorView { name: String avatar: Blob }",
        )
        .unwrap()
        .into_iter()
        .map(|collection| (collection.name.clone(), Arc::new(collection)))
        .collect();
        let avatar = BlobSelection::new(Field::new("avatar"))
            .with_size()
            .with_bytes(Some(slice));
        let mut author = Select::new("AuthorView").with_field_name("author");
        author.fields = vec![
            Requestable::Field(Field::new("name")),
            Requestable::Blob(Box::new(avatar)),
        ];
        let mut select = Select::new("BookView");
        select.fields = vec![Requestable::Select(Box::new(author))];

        let mut rows = [rows];
        let mut refusals = Vec::new();
        select_related_fields(
            &mut rows,
            &select,
            &collections["BookView"],
            &collections,
            &mut refusals,
        )
        .unwrap();
        let [row] = rows;
        (row, refusals.iter().map(ToString::to_string).collect())
    }

    fn author() -> JsonValue {
        json!({ "name": "Frank", "avatar": { "hash": "bafy", "size": 5, "bytes": "aGVsbG8=" } })
    }

    #[test]
    fn a_related_blob_is_read_as_the_query_asks() {
        let asked = json!({ "name": "Frank", "avatar": { "size": 5, "bytes": "ZWw=" } });
        let slice = BlobSlice::new(1, Some(2));

        let (one, refusals) = read(json!({ "author": author() }), slice);
        assert_eq!(one, json!({ "author": asked }));
        assert!(refusals.is_empty());

        let (many, refusals) = read(json!({ "author": [author(), author()] }), slice);
        assert_eq!(many, json!({ "author": [asked, asked] }));
        assert!(refusals.is_empty());
    }

    #[test]
    fn a_related_blob_read_past_its_end_is_refused() {
        let (row, refusals) = read(json!({ "author": author() }), BlobSlice::new(5, None));
        assert_eq!(
            row,
            json!({ "author": { "name": "Frank", "avatar": { "size": 5 } } })
        );
        assert_eq!(
            refusals,
            ["bytes offset is past the end. Field: AuthorView.avatar, Offset: 5, Size: 5"]
        );
    }
}
