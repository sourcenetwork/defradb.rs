//! Reads the Blobs a view's rows carry inside a related document as the query asks.

use std::sync::Arc;

use rapidhash::RapidHashMap;
use schema::CollectionVersion;
use serde_json::Value as JsonValue;

use crate::document::project_blob_partial;
use crate::error::QueryError;
use crate::mapper::{Requestable, Select};

/// A view's related documents come as plain JSON, so no join read their Blobs.
pub(super) fn read_related_blobs(
    rows: &mut [JsonValue],
    select: &Select,
    view: &CollectionVersion,
    collections: &RapidHashMap<String, Arc<CollectionVersion>>,
    refusals: &mut Vec<QueryError>,
) {
    for field in &select.fields {
        let Requestable::Select(nested) = field else {
            continue;
        };
        let Some(related) = related(view, &nested.field.name, collections) else {
            continue;
        };
        for row in rows.iter_mut() {
            let Some(value) = row.get_mut(nested.field.output_name()) else {
                continue;
            };
            let documents = match value {
                JsonValue::Array(documents) => documents.as_mut_slice(),
                document => std::slice::from_mut(document),
            };
            read_own_blobs(documents, nested, related, refusals);
            read_related_blobs(documents, nested, related, collections, refusals);
        }
    }
}

fn read_own_blobs(
    documents: &mut [JsonValue],
    select: &Select,
    collection: &CollectionVersion,
    refusals: &mut Vec<QueryError>,
) {
    for field in &select.fields {
        let Requestable::Blob(blob) = field else {
            continue;
        };
        let is_blob = collection
            .field_by_name(&blob.field.name)
            .is_some_and(|field| field.kind.is_blob());
        if !is_blob {
            continue;
        }
        let read = blob.read(&collection.name);
        for document in documents.iter_mut() {
            if let Some(value) = document.get_mut(blob.field.output_name()) {
                let (projected, refusal) = project_blob_partial(value, &read, None);
                *value = projected;
                refusals.extend(refusal.map(QueryError::from));
            }
        }
    }
}

fn related<'a>(
    collection: &'a CollectionVersion,
    field: &str,
    collections: &'a RapidHashMap<String, Arc<CollectionVersion>>,
) -> Option<&'a CollectionVersion> {
    match collection
        .field_by_name(field)?
        .kind
        .relation_collection_id()?
    {
        "" => Some(collection),
        id => collections
            .values()
            .find(|c| c.collection_id == id || c.version_id == id)
            .or_else(|| collections.get(id))
            .map(Arc::as_ref),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::mapper::{BlobSelection, BlobSlice, Field};

    /// Reads `author { name avatar { size bytes(offset: ..) } }` of a `BookView`.
    fn read(rows: JsonValue, slice: BlobSlice) -> (JsonValue, Vec<String>) {
        let collections: RapidHashMap<String, Arc<CollectionVersion>> = crate::parse_sdl(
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
        read_related_blobs(
            &mut rows,
            &select,
            &collections["BookView"],
            &collections,
            &mut refusals,
        );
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
