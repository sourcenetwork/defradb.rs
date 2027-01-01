//! Blob selections, settled against the schema. The parser sees only names, so it
//! takes any selection of `hash`, `size` and `bytes` for a Blob's members.

use schema::CollectionVersion;
use serde_json::Value;

use crate::mapper::{BlobMember, BlobSelection, Requestable, Select};
use crate::view_source::{selected_from, SourceCollections};

pub(crate) fn is_blob_field(collection: &CollectionVersion, name: &str) -> bool {
    collection
        .field_by_name(name)
        .is_some_and(|field| field.kind.is_blob())
}

/// Whether the parser took any selection, at any depth, for a Blob's.
pub(crate) fn names_blob_members(fields: &[Requestable]) -> bool {
    fields.iter().any(|field| match field {
        Requestable::Blob(_) => true,
        Requestable::Select(nested) => names_blob_members(&nested.fields),
        _ => false,
    })
}

/// `select` with the related documents the parser took for Blobs made documents
/// again, or `None` when it took none.
pub(crate) fn settled<C>(
    select: &Select,
    collection: &CollectionVersion,
    collections: &C,
) -> Option<Select>
where
    C: SourceCollections + ?Sized,
{
    if !has_mistaken(&select.fields, collection, collections, None) {
        return None;
    }
    let mut settled = select.clone();
    settle(&mut settled.fields, collection, collections, None);
    Some(settled)
}

/// `source` is the part of a view's source query that gives the documents of `collection`.
fn is_mistaken(
    blob: &BlobSelection,
    collection: &CollectionVersion,
    source: Option<&Value>,
) -> bool {
    let name = &blob.field.name;
    match collection.field_by_name(name) {
        Some(field) => !field.kind.is_blob(),
        // The source may give a Blob a name its type does not have.
        None => given(source, name).is_none(),
    }
}

/// The field of `source` that is answered as `name`.
fn given<'q>(source: Option<&'q Value>, name: &str) -> Option<&'q Value> {
    let fields = source?.get("Fields")?.as_array()?;
    fields.iter().find(|field| {
        let named = |key| field.get(key).and_then(Value::as_str);
        named("Alias").or_else(|| named("Name")) == Some(name)
    })
}

/// What gives the documents that `nested`, a selection from `collection`, reads.
fn given_to<'q>(
    nested: &Select,
    collection: &'q CollectionVersion,
    source: Option<&'q Value>,
) -> Option<&'q Value> {
    let source = source.or_else(|| collection.query.as_ref().map(|source| &source.query));
    match nested.field.name.as_str() {
        "GROUP" => source,
        name => given(source, name),
    }
}

fn has_mistaken<C>(
    fields: &[Requestable],
    collection: &CollectionVersion,
    collections: &C,
    source: Option<&Value>,
) -> bool
where
    C: SourceCollections + ?Sized,
{
    fields.iter().any(|field| match field {
        Requestable::Blob(blob) => is_mistaken(blob, collection, source),
        Requestable::Select(nested) => {
            read_from(nested, collection, collections).is_some_and(|target| {
                let below = given_to(nested, collection, source);
                has_mistaken(&nested.fields, target, collections, below)
            })
        }
        _ => false,
    })
}

fn settle<C>(
    fields: &mut [Requestable],
    collection: &CollectionVersion,
    collections: &C,
    source: Option<&Value>,
) where
    C: SourceCollections + ?Sized,
{
    for field in fields {
        match field {
            Requestable::Blob(blob) if is_mistaken(blob, collection, source) => {
                *field = Requestable::Select(Box::new((**blob).clone().into_nested_select()));
            }
            Requestable::Select(nested) => {
                if let Some(target) = read_from(nested, collection, collections) {
                    let below = given_to(nested, collection, source);
                    settle(&mut nested.fields, target, collections, below);
                }
            }
            _ => {}
        }
    }
}

/// The collection that `nested`, a field of `collection`, reads.
pub(crate) fn read_from<'c, C>(
    nested: &Select,
    collection: &'c CollectionVersion,
    collections: &'c C,
) -> Option<&'c CollectionVersion>
where
    C: SourceCollections + ?Sized,
{
    if nested.general_join.is_some() {
        return collections.source_collection(&nested.collection_name);
    }
    selected_from(collection, &nested.field.name, collections)
}

fn reads_bytes(blob: &BlobSelection) -> bool {
    blob.bytes
        || blob.slice.is_some()
        || blob
            .named
            .iter()
            .any(|named| matches!(named.member, BlobMember::Bytes(_)))
}

/// Drops from a view's `source` the bytes of related documents and groups that
/// `asked`, the query of the view, does not select. A slice stays: it is checked.
pub(crate) fn leave_out_unasked_bytes(source: &mut [Requestable], asked: &[&Requestable]) {
    for requestable in source {
        let Requestable::Select(nested) = requestable else {
            continue;
        };
        let fields: Vec<&Requestable> = asked
            .iter()
            .filter_map(|asked| match asked {
                Requestable::Select(asked) if asked.field.name == nested.field.output_name() => {
                    Some(&asked.fields)
                }
                _ => None,
            })
            .flatten()
            .collect();
        for inner in &mut nested.fields {
            let Requestable::Blob(blob) = inner else {
                continue;
            };
            blob.bytes &= fields.iter().any(|field| {
                matches!(field, Requestable::Blob(asked)
                    if asked.field.name == blob.field.output_name()
                        && reads_bytes(asked))
            });
        }
        leave_out_unasked_bytes(&mut nested.fields, &fields);
    }
}
